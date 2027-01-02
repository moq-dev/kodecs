use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::*;
use objc2_core_video::*;
use objc2_video_toolbox::*;

use super::{PixelBuffer, check, created, flag, require_hardware};
use crate::{
	Applied, Codec, Config, EncodedFrame, Error, FrameDrops, FrameRate, Matrix, ParameterSets, Primaries, Profile,
	Transfer, sink,
};

// These key names work before macOS 13 / iOS 16 without linking newer symbols.
const MIN_QP: &str = "MinAllowedFrameQP";
const MAX_QP: &str = "MaxAllowedFrameQP";

/// An Annex B picture and whether it is a keyframe. A dropped frame reports `None`.
type Sink = sink::Sink<(Codec, FrameDrops), EncodedFrame>;

struct Session {
	raw: CFRetained<VTCompressionSession>,
}

impl Drop for Session {
	fn drop(&mut self) {
		// SAFETY: finish pending output and invalidate before releasing the
		// callback context, including on a partial setup or encode error.
		unsafe {
			self.raw.complete_frames(kCMTimeInvalid);
			self.raw.invalidate();
		}
	}
}

/// Pipelined, real-time hardware encoder.
pub struct Encoder {
	// Rust drops fields in declaration order. Fence and invalidate before
	// freeing the sink, even if setup fails or output is never received.
	session: Option<Session>,
	sink: Option<Sink>,
	config: Config,
	applied: Applied,
	force: CFRetained<CFDictionary<CFString, CFBoolean>>,
	time: i64,
}

impl Encoder {
	/// Open a real-time hardware session with no frame reordering.
	pub fn new(config: Config) -> Result<Self, Error> {
		config.validate()?;
		let codec = config.profile.codec();
		let sink = Sink::new((codec, config.rate.frame_drops), config.pipeline_depth.get())?;
		let mut raw = ptr::null_mut();
		let codec_type = match codec {
			Codec::H264 => kCMVideoCodecType_H264,
			Codec::H265 => kCMVideoCodecType_HEVC,
		};
		// SAFETY: the hardware specification is a CFString -> CFBoolean dictionary.
		// The shared sink lives through invalidation and raw receives a Create retain.
		let raw = unsafe {
			let require_hardware = CFString::from_static_str("RequireHardwareAcceleratedVideoEncoder");
			let spec = flag(&require_hardware);
			let status = VTCompressionSession::create(
				None,
				config.width.get() as i32,
				config.height.get() as i32,
				codec_type,
				Some((*spec).as_ref()),
				None,
				None,
				Some(output),
				sink.context(),
				NonNull::from(&mut raw),
			);
			created("VTCompressionSessionCreate", status, raw)?
		};
		let session = Session { raw };
		let raw = &session.raw;
		let FrameRate { numerator, denominator } = config.framerate;
		// SAFETY: framework keys and values below are process-lifetime CFStrings.
		let force = unsafe {
			set(
				raw,
				kVTCompressionPropertyKey_AllowFrameReordering,
				CFBoolean::new(false),
			)?;
			set(raw, kVTCompressionPropertyKey_RealTime, CFBoolean::new(true))?;
			let profile = match config.profile {
				Profile::H264Baseline => kVTProfileLevel_H264_Baseline_AutoLevel,
				Profile::H264Main => kVTProfileLevel_H264_Main_AutoLevel,
				Profile::H264High => kVTProfileLevel_H264_High_AutoLevel,
				Profile::H265Main => kVTProfileLevel_HEVC_Main_AutoLevel,
			};
			set(raw, kVTCompressionPropertyKey_ProfileLevel, profile)?;
			set(
				raw,
				kVTCompressionPropertyKey_ExpectedFrameRate,
				&CFNumber::new_f64(f64::from(numerator.get()) / f64::from(denominator.get())),
			)?;
			let primaries = match config.color.primaries {
				Primaries::Bt709 => kCVImageBufferColorPrimaries_ITU_R_709_2,
				Primaries::Bt2020 => kCVImageBufferColorPrimaries_ITU_R_2020,
				Primaries::Smpte170m => kCVImageBufferColorPrimaries_SMPTE_C,
				Primaries::Bt470bg => kCVImageBufferColorPrimaries_EBU_3213,
			};
			let transfer = match config.color.transfer {
				Transfer::Bt709 => kCVImageBufferTransferFunction_ITU_R_709_2,
				Transfer::Pq => kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ,
				Transfer::Hlg => kCVImageBufferTransferFunction_ITU_R_2100_HLG,
			};
			let matrix = match config.color.matrix {
				Matrix::Bt709 => kCVImageBufferYCbCrMatrix_ITU_R_709_2,
				Matrix::Bt601 => kCVImageBufferYCbCrMatrix_ITU_R_601_4,
				Matrix::Bt2020 => kCVImageBufferYCbCrMatrix_ITU_R_2020,
			};
			set(raw, kVTCompressionPropertyKey_ColorPrimaries, primaries)?;
			set(raw, kVTCompressionPropertyKey_TransferFunction, transfer)?;
			set(raw, kVTCompressionPropertyKey_YCbCrMatrix, matrix)?;
			let using_hardware = CFString::from_static_str("UsingHardwareAcceleratedVideoEncoder");
			require_hardware(raw, &using_hardware)?;
			flag(kVTEncodeFrameOptionKey_ForceKeyFrame)
		};
		let min = CFString::from_static_str(MIN_QP);
		let max = CFString::from_static_str(MAX_QP);
		let mut supported = ptr::null();
		// SAFETY: Copy returns a retained dictionary keyed by CFString.
		let supported = unsafe {
			let status = VTSessionCopySupportedPropertyDictionary(raw, NonNull::from(&mut supported));
			created("VTSessionCopySupportedPropertyDictionary", status, supported.cast_mut())?
		};
		// SAFETY: the keys are live CFStrings for the duration of the lookup.
		let has = |key: &CFString| unsafe { supported.contains_ptr_key(ptr::from_ref(key).cast()) };
		let applied = config.resolve(has(&min), has(&max))?;
		set_rate(raw, applied)?;
		for (key, bound) in [(&min, applied.rate.min_qp), (&max, applied.rate.max_qp)] {
			if let Some(qp) = bound {
				set(raw, key, &CFNumber::new_i32(i32::from(qp)))?;
			}
		}
		Ok(Self {
			session: Some(session),
			sink: Some(sink),
			config,
			applied,
			force,
			time: 0,
		})
	}

	/// The controls accepted at open or the last successful bitrate update.
	pub fn applied(&self) -> Applied {
		self.applied
	}

	/// Retune the average and any configured limits without forcing an IDR.
	/// A framework error during the update closes the encoder.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		let mut config = self.config;
		config.rate.bitrate = bitrate;
		config.validate()?;
		let mut applied = self.applied;
		applied.rate.bitrate = bitrate;
		let session = self.session.take().ok_or(Error::Closed)?;
		set_rate(&session.raw, applied)?;
		self.session = Some(session);
		self.config = config;
		self.applied = applied;
		Ok(())
	}

	/// Submit an NV12 surface. The caller timestamp is opaque and may repeat.
	/// An unhonored keyframe request is retried on the next submission after
	/// its callback. Check [EncodedFrame::keyframe] for the actual result.
	/// [Error::Full] leaves the input unconsumed. Call [Self::receive] to
	/// make room, or [Self::flush] if the hardware is holding frames.
	pub fn submit(&mut self, frame: &PixelBuffer, timestamp: u64, keyframe: bool) -> Result<(), Error> {
		let session = self.session.as_ref().ok_or(Error::Closed)?;
		if frame.width() != self.config.width.get() as usize
			|| frame.height() != self.config.height.get() as usize
			|| frame.range() != self.config.color.range
		{
			return Err(Error::Layout);
		}
		let FrameRate { numerator, denominator } = self.config.framerate;
		let next = self
			.time
			.checked_add(i64::from(denominator.get()))
			.ok_or(Error::FrameRate)?;
		let sink = self.sink.as_ref().ok_or(Error::Closed)?;
		let (token, force) = sink.reserve(timestamp, None, keyframe)?;
		let props = force.then(|| (*self.force).as_ref());
		// SAFETY: VT retains the input if needed after submission. The frame
		// refcon is only echoed. Session fences before releasing its sink.
		let status = unsafe {
			let pts = CMTime::new(self.time, numerator.get() as i32);
			session
				.raw
				.encode_frame(frame.buffer(), pts, kCMTimeInvalid, props, token, ptr::null_mut())
		};
		if let Err(error) = check("VTCompressionSessionEncodeFrame", status) {
			self.session = None;
			return Err(error);
		}
		self.time = next;
		Ok(())
	}

	/// Take the next completed picture in submission order without waiting.
	/// Allowed drops are skipped. A callback error closes the session.
	pub fn receive(&mut self) -> Result<Option<EncodedFrame>, Error> {
		let sink = self.sink.as_ref().ok_or(Error::Closed)?;
		loop {
			let packet = match sink.take(false) {
				Ok(Some(output)) => output.frame,
				Ok(None) if self.session.is_some() => return Ok(None),
				Ok(None) => return Err(Error::Closed),
				Err(error) => Err(error),
			};
			match packet {
				Ok(None) => continue,
				Ok(frame) => return Ok(frame),
				Err(error) => {
					self.session = None;
					self.sink = None;
					return Err(error);
				}
			}
		}
	}

	/// Block until every submission completes, leaving output for [Self::receive].
	/// Per-frame errors are returned by receive after any earlier packets.
	/// The session remains available for further input on success.
	pub fn flush(&mut self) -> Result<(), Error> {
		let session = self.session.take().ok_or(Error::Closed)?;
		// SAFETY: invalid time fences all pending compression callbacks.
		check("VTCompressionSessionCompleteFrames", unsafe {
			session.raw.complete_frames(kCMTimeInvalid)
		})?;
		self.sink.as_ref().ok_or(Error::Closed)?.check_fenced()?;
		self.session = Some(session);
		Ok(())
	}
}

fn set(raw: &VTCompressionSession, key: &CFString, value: &CFType) -> Result<(), Error> {
	// SAFETY: the private callers supply the documented CF type for each key.
	check("VTSessionSetProperty", unsafe {
		VTSessionSetProperty(raw, key, Some(value))
	})
}

fn set_rate(raw: &VTCompressionSession, applied: Applied) -> Result<(), Error> {
	// SAFETY: these are process-lifetime framework constants.
	let (average, limits) = unsafe {
		(
			kVTCompressionPropertyKey_AverageBitRate,
			kVTCompressionPropertyKey_DataRateLimits,
		)
	};
	set(raw, average, &CFNumber::new_i32(applied.rate.bitrate.get() as i32))?;
	if let Some(windows) = applied.limits() {
		let numbers = windows.map(|(bytes, seconds)| [CFNumber::new_f64(bytes), CFNumber::new_f64(seconds)]);
		let [[a, b], [c, d]] = &numbers;
		let refs: [&CFNumber; 4] = [a, b, c, d];
		set(raw, limits, &CFArray::from_objects(&refs))?;
	}
	Ok(())
}

unsafe extern "C-unwind" fn output(
	context: *mut c_void,
	token: *mut c_void,
	status: i32,
	_: VTEncodeInfoFlags,
	sample: *mut CMSampleBuffer,
) {
	// SAFETY: Session keeps the sink it registered until after invalidation. VideoToolbox
	// lends the sample to this callback, on any thread, and null denotes a drop.
	unsafe {
		Sink::report(context, token, |&(codec, drops), timestamp| {
			check("encode callback", status)?;
			let Some(sample) = sample.as_ref() else {
				return if drops == FrameDrops::Never {
					Err(Error::Dropped)
				} else {
					Ok((None, false))
				};
			};
			let frame = unpack(codec, sample, timestamp)?;
			let keyframe = frame.keyframe;
			Ok((Some(frame), keyframe))
		});
	}
}

fn unpack(codec: Codec, sample: &CMSampleBuffer, timestamp: u64) -> Result<EncodedFrame, Error> {
	let get = match codec {
		Codec::H264 => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
		Codec::H265 => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
	};
	// SAFETY: sample is the live output of the session configured for codec.
	// Core Media owns the description and block throughout the following reads.
	let (format, block) = unsafe {
		(
			sample.format_description().ok_or(Error::Output("format description"))?,
			sample.data_buffer().ok_or(Error::Output("data buffer"))?,
		)
	};
	let (mut count, mut prefix) = (0, 0);
	// SAFETY: null outputs request just the count and prefix size.
	check("parameter set count", unsafe {
		get(&format, 0, ptr::null_mut(), ptr::null_mut(), &mut count, &mut prefix)
	})?;
	let mut sets = Vec::new();
	sets.try_reserve_exact(count).map_err(|_| Error::OutOfMemory)?;
	for index in 0..count {
		let (mut data, mut size) = (ptr::null(), 0);
		// SAFETY: the index is in range and the two out pointers are writable.
		check("parameter set", unsafe {
			get(&format, index, &mut data, &mut size, ptr::null_mut(), ptr::null_mut())
		})?;
		if data.is_null() || size > isize::MAX as usize {
			return Err(Error::Output("parameter set"));
		}
		// SAFETY: the format owns size contiguous bytes until we copy the sets below.
		sets.push(unsafe { std::slice::from_raw_parts(data, size) });
	}
	let params = ParameterSets::from_nals(codec, sets)?;
	// SAFETY: copy exactly the reported length into owned memory. Core Media
	// also supports discontiguous blocks, so a single data pointer is insufficient.
	let bytes = unsafe {
		let mut bytes = Vec::new();
		let len = block.data_length();
		bytes.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
		bytes.resize(len, 0);
		check(
			"CMBlockBufferCopyDataBytes",
			block.copy_data_bytes(0, bytes.len(), NonNull::from(bytes.as_mut_slice()).cast()),
		)?;
		bytes
	};
	EncodedFrame::from_sample(&params, &bytes, prefix as usize, timestamp)
}

#[cfg(test)]
mod test;
