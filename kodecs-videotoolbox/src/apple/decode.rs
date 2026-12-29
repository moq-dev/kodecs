use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_core_media::*;
use objc2_core_video::{CVImageBuffer, CVPixelBuffer, kCVPixelBufferPixelFormatTypeKey};
use objc2_video_toolbox::*;

use super::{PixelBuffer, check, created, flag, pixel, require_hardware};
use crate::{AccessUnit, Codec, Error, ParameterSets, Range, framing::Rasl, order::Order};

/// One retained surface in presentation order.
#[derive(Debug)]
#[non_exhaustive]
pub struct DecodedFrame {
	/// Presentation time in microseconds, as supplied to Decoder::decode.
	pub pts: i64,
	/// The original NV12 surface returned by VideoToolbox.
	pub pixels: PixelBuffer,
}

/// A single hardware stream. The first picture opens the session from the
/// current parameter sets. Changing those sets requires a random access frame.
pub struct Decoder {
	codec: Codec,
	parameters: ParameterSets,
	session: Option<Session>,
	order: Order<DecodedFrame>,
	low_delay: bool,
	closed: bool,
	rasl: Rasl,
}

impl Decoder {
	/// Read presentation reorder depth from each sequence parameter set.
	pub fn new(codec: Codec) -> Self {
		Self {
			codec,
			parameters: ParameterSets::new(codec),
			session: None,
			order: Order::new(),
			low_delay: false,
			closed: false,
			rasl: Rasl::default(),
		}
	}

	/// For streams guaranteed to arrive in presentation order, such as this
	/// crate's encoder output. Never holds a picture back, even if the SPS permits
	/// reordering.
	pub fn low_delay(codec: Codec) -> Self {
		Self {
			low_delay: true,
			..Self::new(codec)
		}
	}

	/// Submit exactly one Annex B access unit in decode order. Headers may
	/// arrive separately. Returns every picture ready for presentation. One that
	/// arrives later than the SPS's reorder depth allows is returned at once.
	/// A random-access timestamp that moves back starts a new timeline.
	/// An error drops the active hardware session. The next picture must be a
	/// random-access picture before decoding can resume. Finish releases any
	/// pictures already ready for presentation.
	pub fn decode(&mut self, data: &[u8], pts: i64) -> Result<Vec<DecodedFrame>, Error> {
		if self.closed {
			return Err(Error::Closed);
		}
		self.closed = true;
		// Keep the guard scoped to this synchronous submission. VideoToolbox can
		// report a dropped or undecodable picture, and the caller must be able to
		// recover with the next random-access picture instead of being stuck in
		// the re-entry guard forever.
		let result = (|| {
			let unit = AccessUnit::parse(self.codec, data)?;
			if self.parameters.update(unit.parameters.clone())? {
				self.session = None;
			}
			let restarted = if unit.keyframe {
				self.order.restart_if_earlier(pts)
			} else {
				None
			};
			let skip = self.rasl.skips(&unit, self.session.is_none() || restarted.is_some());
			let mut ready = restarted.unwrap_or_default();
			if unit.has_picture && !skip {
				if self.session.is_none() {
					if !unit.keyframe {
						return Err(Error::Bitstream("expected random access at sequence start"));
					}
					self.session = Some(Session::new(self.codec, &self.parameters)?);
				}
				let session = self.session.as_ref().ok_or(Error::Closed)?;
				if let Some(pixels) = session.submit(&unit.sample, pts)? {
					let depth = if self.low_delay { 0 } else { session.depth };
					ready.extend(self.order.push(pts, DecodedFrame { pts, pixels }, depth));
				}
			}
			Ok(ready)
		})();
		self.closed = false;
		if result.is_err() {
			self.session = None;
		}
		result
	}

	/// Release any pictures still held for presentation at end of stream.
	pub fn finish(self) -> Vec<DecodedFrame> {
		self.order.finish()
	}
}

struct Session {
	raw: CFRetained<VTDecompressionSession>,
	format: CFRetained<CMFormatDescription>,
	depth: usize,
	range: Range,
}

impl Drop for Session {
	fn drop(&mut self) {
		// SAFETY: no new submissions are possible and the session is retained
		// until all outstanding work has completed and it has been invalidated.
		unsafe {
			self.raw.wait_for_asynchronous_frames();
			self.raw.invalidate();
		}
	}
}

impl Session {
	fn new(codec: Codec, sets: &ParameterSets) -> Result<Self, Error> {
		let (depth, range) = sets.sequence()?;
		let format = description(codec, &sets.ordered()?)?;
		let record = VTDecompressionOutputCallbackRecord {
			decompressionOutputCallback: Some(output),
			decompressionOutputRefCon: ptr::null_mut(),
		};
		let mut raw = ptr::null_mut();
		// SAFETY: the dictionaries contain the specified Boolean hardware and
		// numeric NV12 pixel-format keys. Create copies the callback record.
		let raw = unsafe {
			let require_hardware = CFString::from_static_str("RequireHardwareAcceleratedVideoDecoder");
			let spec = flag(&require_hardware);
			let pixel_format = CFNumber::new_i32(pixel::format(range) as i32);
			let attrs = CFDictionary::from_slices(&[kCVPixelBufferPixelFormatTypeKey], &[&*pixel_format]);
			let status = VTDecompressionSession::create(
				None,
				&format,
				Some((*spec).as_ref()),
				Some((*attrs).as_ref()),
				&record,
				NonNull::from(&mut raw),
			);
			created("VTDecompressionSessionCreate", status, raw)?
		};
		let session = Self {
			raw,
			format,
			depth,
			range,
		};
		let using_hardware = CFString::from_static_str("UsingHardwareAcceleratedVideoDecoder");
		require_hardware(&session.raw, &using_hardware)?;
		Ok(session)
	}

	fn submit(&self, bytes: &[u8], pts: i64) -> Result<Option<PixelBuffer>, Error> {
		// SAFETY: CMTime accepts signed values with a positive timescale.
		let time = unsafe { CMTime::new(pts, 1_000_000) };
		let buffer = sample(bytes, &self.format, time)?;
		let mut slot = Slot { time, picture: None };
		// SAFETY: DecodeFrame with neither async nor temporal processing is
		// documented to call back before returning. This one-sample buffer
		// borrows the stack slot exclusively until the call completes.
		check("VTDecompressionSessionDecodeFrame", unsafe {
			self.raw.decode_frame(
				&buffer,
				VTDecodeFrameFlags::empty(),
				ptr::from_mut(&mut slot).cast(),
				ptr::null_mut(),
			)
		})?;
		let Some(pixels) = slot.picture.ok_or(Error::Output("missing decode callback"))?? else {
			return Ok(None);
		};
		if pixels.range() != self.range {
			return Err(Error::Layout);
		}
		Ok(Some(pixels))
	}
}

struct Slot {
	time: CMTime,
	picture: Option<Result<Option<PixelBuffer>, Error>>,
}

unsafe extern "C-unwind" fn output(
	_: *mut c_void,
	source: *mut c_void,
	status: i32,
	_: VTDecodeInfoFlags,
	image: *mut CVImageBuffer,
	pts: CMTime,
	_: CMTime,
) {
	// SAFETY: submit supplies exactly one sample with a unique live callback slot.
	let slot = unsafe { &mut *source.cast::<Slot>() };
	slot.picture = Some(check("decode callback", status).and_then(|()| {
		if slot.picture.is_some() || pts != slot.time {
			return Err(Error::Output("unexpected decoded picture"));
		}
		let Some(image) = NonNull::new(image) else {
			return Ok(None);
		};
		// SAFETY: the requested NV12 output is a CVPixelBuffer borrowed from
		// the callback. Retain it now to prevent reuse by the decoder's pool.
		PixelBuffer::import(unsafe { CFRetained::retain(image.cast::<CVPixelBuffer>()) }).map(Some)
	}));
}

fn description(codec: Codec, sets: &[&[u8]]) -> Result<CFRetained<CMFormatDescription>, Error> {
	let pointers: Vec<_> = sets.iter().map(|s| NonNull::from(*s).cast::<u8>()).collect();
	let sizes: Vec<_> = sets.iter().map(|s| s.len()).collect();
	let mut out = ptr::null();
	let p = NonNull::from(pointers.as_slice()).cast();
	let n = NonNull::from(sizes.as_slice()).cast();
	// SAFETY: both arrays hold sets.len() entries and each NAL lives through
	// Create. Four bytes matches AccessUnit::parse's sample length prefixes.
	unsafe {
		let status = match codec {
			Codec::H264 => {
				CMVideoFormatDescriptionCreateFromH264ParameterSets(None, sets.len(), p, n, 4, NonNull::from(&mut out))
			}
			Codec::H265 => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
				None,
				sets.len(),
				p,
				n,
				4,
				None,
				NonNull::from(&mut out),
			),
		};
		created(
			"CMVideoFormatDescriptionCreateFromParameterSets",
			status,
			out.cast_mut(),
		)
	}
}

fn sample(bytes: &[u8], format: &CMFormatDescription, time: CMTime) -> Result<CFRetained<CMSampleBuffer>, Error> {
	let len = bytes.len();
	let mut block = ptr::null_mut();
	// SAFETY: allocate len bytes inside Core Media, then fill that entire
	// range. No pointer into the input slice escapes the copy.
	let block = unsafe {
		let status = CMBlockBuffer::create_with_memory_block(
			None,
			ptr::null_mut(),
			len,
			None,
			ptr::null(),
			0,
			len,
			kCMBlockBufferAssureMemoryNowFlag,
			NonNull::from(&mut block),
		);
		let block = created("CMBlockBufferCreateWithMemoryBlock", status, block)?;
		check(
			"CMBlockBufferReplaceDataBytes",
			CMBlockBuffer::replace_data_bytes(NonNull::from(bytes).cast(), &block, 0, len),
		)?;
		block
	};
	let mut out = ptr::null_mut();
	// SAFETY: one timing and one length describe exactly the one sample in
	// block. CreateReady retains block and format and returns an owned sample.
	unsafe {
		let timing = CMSampleTimingInfo {
			duration: kCMTimeInvalid,
			presentationTimeStamp: time,
			decodeTimeStamp: kCMTimeInvalid,
		};
		let status = CMSampleBuffer::create_ready(
			None,
			Some(&block),
			Some(format),
			1,
			1,
			&timing,
			1,
			&len,
			NonNull::from(&mut out),
		);
		created("CMSampleBufferCreateReady", status, out)
	}
}
