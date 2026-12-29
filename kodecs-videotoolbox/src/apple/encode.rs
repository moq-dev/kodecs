use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::{self, NonNull};
use std::sync::Mutex;

use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::*;
use objc2_core_video::*;
use objc2_video_toolbox::*;

use super::{PixelBuffer, check, created, flag, require_hardware};
use crate::{
	Applied, Codec, Config, EncodedFrame, Error, FrameDrops, Matrix, ParameterSets, Primaries, Profile, Transfer,
};

// These key names work before macOS 13 / iOS 16 without linking newer symbols.
const MIN_QP: &str = "MinAllowedFrameQP";
const MAX_QP: &str = "MaxAllowedFrameQP";

struct Sink {
	codec: Codec,
	output: Mutex<Option<Result<Option<EncodedFrame>, Error>>>,
}

struct Session {
	raw: CFRetained<VTCompressionSession>,
	sink: Box<Sink>,
}

impl Drop for Session {
	fn drop(&mut self) {
		// SAFETY: finish pending output and invalidate before freeing the
		// stable callback context, including on a partial setup or encode error.
		unsafe {
			self.raw.complete_frames(kCMTimeInvalid);
			self.raw.invalidate();
		}
	}
}

/// Synchronous hardware encoder. Each call completes one submission.
pub struct Encoder {
	session: Session,
	config: Config,
	applied: Applied,
	force: CFRetained<CFDictionary<CFString, CFBoolean>>,
	time: i64,
	pending: bool,
	closed: bool,
}

impl Encoder {
	/// Open a real-time hardware session with no frame reordering.
	pub fn new(config: Config) -> Result<Self, Error> {
		config.validate()?;
		let codec = config.profile.codec();
		let sink = Box::new(Sink {
			codec,
			output: Mutex::default(),
		});
		let mut raw = ptr::null_mut();
		let codec_type = match codec {
			Codec::H264 => kCMVideoCodecType_H264,
			Codec::H265 => kCMVideoCodecType_HEVC,
		};
		// SAFETY: the hardware specification is a CFString -> CFBoolean dictionary.
		// The boxed mutex lives through invalidation and raw receives a Create retain.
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
				ptr::from_ref(&*sink).cast_mut().cast(),
				NonNull::from(&mut raw),
			);
			created("VTCompressionSessionCreate", status, raw)?
		};
		let session = Session { raw, sink };
		let raw = &session.raw;
		let (n, d) = config.frame_rate;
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
				&CFNumber::new_f64(f64::from(n.get()) / f64::from(d.get())),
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
			session,
			config,
			applied,
			force,
			time: 0,
			pending: false,
			closed: false,
		})
	}

	/// The controls accepted at open or the last successful bitrate update.
	pub fn applied(&self) -> Applied {
		self.applied
	}

	/// Retune the average and any configured limits without forcing an IDR.
	/// A framework error during the update closes the encoder.
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		if self.closed {
			return Err(Error::Closed);
		}
		let mut config = self.config;
		config.rate.bitrate = bitrate;
		config.validate()?;
		let mut applied = self.applied;
		applied.rate.bitrate = bitrate;
		self.closed = true;
		set_rate(&self.session.raw, applied)?;
		self.config = config;
		self.applied = applied;
		self.closed = false;
		Ok(())
	}

	/// Submit an NV12 surface. A dropped frame returns None only if allowed,
	/// and a keyframe request carries forward until the encoder honors it. Check
	/// EncodedFrame::keyframe. Session errors are terminal.
	pub fn encode(&mut self, frame: &PixelBuffer, force_keyframe: bool) -> Result<Option<EncodedFrame>, Error> {
		if self.closed {
			return Err(Error::Closed);
		}
		if frame.width() != self.config.width.get() as usize
			|| frame.height() != self.config.height.get() as usize
			|| frame.range() != self.config.color.range
		{
			return Err(Error::Layout);
		}
		self.closed = true;
		let (n, d) = self.config.frame_rate;
		self.pending |= force_keyframe;
		let props = self.pending.then(|| (*self.force).as_ref());
		let session = &self.session.raw;
		// SAFETY: frame and options live through submission. CompleteFrames with
		// invalid time drains every callback before we inspect the sink.
		unsafe {
			let pts = CMTime::new(self.time, n.get() as i32);
			self.time = self.time.checked_add(i64::from(d.get())).ok_or(Error::FrameRate)?;
			check(
				"VTCompressionSessionEncodeFrame",
				session.encode_frame(
					frame.buffer(),
					pts,
					kCMTimeInvalid,
					props,
					ptr::null_mut(),
					ptr::null_mut(),
				),
			)?;
			check(
				"VTCompressionSessionCompleteFrames",
				session.complete_frames(kCMTimeInvalid),
			)?;
		}
		let output = self
			.session
			.sink
			.output
			.lock()
			.map_err(|_| Error::Output("encode callback"))?
			.take()
			.ok_or(Error::Output("missing encode callback"))??;
		match &output {
			None if self.applied.rate.frame_drops == FrameDrops::Never => return Err(Error::Dropped),
			// VideoToolbox does not promise to honor every request.
			Some(frame) if frame.keyframe => self.pending = false,
			_ => {}
		}
		self.closed = false;
		Ok(output)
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
		let refs: Vec<&CFNumber> = numbers.iter().flatten().map(|n| &**n).collect();
		set(raw, limits, &CFArray::from_objects(&refs))?;
	}
	Ok(())
}

unsafe extern "C-unwind" fn output(
	context: *mut c_void,
	_: *mut c_void,
	status: i32,
	_: VTEncodeInfoFlags,
	sample: *mut CMSampleBuffer,
) {
	// SAFETY: Session owns the stable sink until invalidation. VideoToolbox
	// borrows the sample to us for this callback, including on a worker thread.
	let sink = unsafe { &*context.cast::<Sink>() };
	let result = check("encode callback", status).and_then(|()| {
		// SAFETY: null denotes a drop, otherwise the callback has a live sample.
		unsafe { sample.as_ref() }.map(|s| unpack(sink.codec, s)).transpose()
	});
	if let Ok(mut slot) = sink.output.lock() {
		*slot = Some(if slot.is_some() {
			Err(Error::Output("multiple encode callbacks"))
		} else {
			result
		});
	}
}

fn unpack(codec: Codec, sample: &CMSampleBuffer) -> Result<EncodedFrame, Error> {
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
		let mut bytes = vec![0; block.data_length()];
		check(
			"CMBlockBufferCopyDataBytes",
			block.copy_data_bytes(0, bytes.len(), NonNull::from(bytes.as_mut_slice()).cast()),
		)?;
		bytes
	};
	EncodedFrame::from_sample(&params, &bytes, prefix as usize)
}

#[cfg(test)]
mod test;
