use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::Arc;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_core_media::*;
use objc2_core_video::{CVImageBuffer, CVPixelBuffer, kCVPixelBufferPixelFormatTypeKey};
use objc2_video_toolbox::*;

use super::{PixelBuffer, check, created, flag, pixel, require_hardware};
use crate::{Codec, Error, ParameterSets, Range, sink, stream};

/// One retained surface in presentation order.
#[derive(Debug)]
#[non_exhaustive]
pub struct DecodedFrame {
	/// The timestamp its access unit was submitted with.
	pub timestamp: u64,
	/// The original NV12 surface returned by VideoToolbox.
	pub pixels: PixelBuffer,
}

/// A single hardware stream. The first picture opens the session from the
/// current parameter sets. Changing those sets requires a random access frame.
pub struct Decoder(stream::Stream<Session>);

impl Decoder {
	/// Read presentation reorder depth from each sequence parameter set.
	pub fn new(codec: Codec) -> Self {
		Self(stream::Stream::new(codec, false))
	}

	/// For streams guaranteed to arrive in presentation order, such as this
	/// crate's encoder output. Never holds a picture back, even if the SPS permits
	/// reordering.
	pub fn low_delay(codec: Codec) -> Self {
		Self(stream::Stream::new(codec, true))
	}

	/// Submit exactly one Annex B access unit in decode order. Headers may
	/// arrive separately. Timestamps may use any unit. They order
	/// presentation and come back unchanged. Returns every picture ready for presentation. One that
	/// arrives later than the SPS's reorder depth allows is returned at once.
	/// A random-access timestamp before any earlier picture's starts a new timeline.
	/// An error drops the active hardware session. The next picture must be a
	/// random-access picture before decoding can resume. Pictures already decoded
	/// stay held for a later call or [`Self::finish`]. An SPS that is malformed or not
	/// 8-bit 4:2:0 leaves the current one in place, but one that only the hardware
	/// refuses replaces it.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: u64) -> Result<Vec<DecodedFrame>, Error> {
		self.0.decode(access_unit, timestamp)
	}

	/// Release any pictures still held for presentation at end of stream.
	pub fn finish(self) -> Vec<DecodedFrame> {
		self.0.finish()
	}
}

/// What one callback reports. A dropped picture has no pixels.
struct Output {
	time: CMTime,
	pixels: Option<PixelBuffer>,
}

type Sink = sink::Sink<(), Output>;

struct Session {
	raw: CFRetained<VTDecompressionSession>,
	format: CFRetained<CMFormatDescription>,
	range: Range,
	/// The callback context, which outlives `raw`'s last callback.
	sink: Arc<Sink>,
}

impl Drop for Session {
	fn drop(&mut self) {
		// SAFETY: no new submissions are possible. Finish outstanding work and
		// invalidate before releasing the callback context.
		unsafe {
			self.raw.wait_for_asynchronous_frames();
			self.raw.invalidate();
		}
	}
}

impl stream::Session for Session {
	type Picture = DecodedFrame;

	fn open(codec: Codec, sets: &ParameterSets, range: Range) -> Result<Self, Error> {
		let format = description(codec, &sets.ordered()?)?;
		let sink = Sink::new(());
		let record = VTDecompressionOutputCallbackRecord {
			decompressionOutputCallback: Some(output),
			decompressionOutputRefCon: sink.context(),
		};
		let mut raw = ptr::null_mut();
		// SAFETY: the dictionaries contain the specified Boolean hardware and
		// numeric NV12 pixel-format keys. Create copies the callback record,
		// whose shared sink lives through invalidation.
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
			range,
			sink,
		};
		let using_hardware = CFString::from_static_str("UsingHardwareAcceleratedVideoDecoder");
		require_hardware(&session.raw, &using_hardware)?;
		Ok(session)
	}

	fn submit(&mut self, bytes: &[u8], timestamp: u64) -> Result<Option<DecodedFrame>, Error> {
		// The session only echoes the time, so a large one may wrap to negative.
		// SAFETY: CMTime accepts signed values with a positive timescale.
		let time = unsafe { CMTime::new(timestamp.cast_signed(), 1_000_000) };
		let buffer = sample(bytes, &self.format, time)?;
		let mut info = VTDecodeInfoFlags::empty();
		// SAFETY: the sample lives through the call and info is writable. The callback
		// only needs the session's own sink, so no per-frame context is passed.
		check("VTDecompressionSessionDecodeFrame", unsafe {
			self.raw
				.decode_frame(&buffer, VTDecodeFrameFlags::empty(), ptr::null_mut(), &mut info)
		})?;
		// DecodeFrame calls back before it returns, unless it reports that the decode is, or
		// was, asynchronous. Then the callback may still be pending.
		if info.contains(VTDecodeInfoFlags::Asynchronous) {
			// SAFETY: this only waits for the session's outstanding callbacks.
			check("VTDecompressionSessionWaitForAsynchronousFrames", unsafe {
				self.raw.wait_for_asynchronous_frames()
			})?;
		}
		let output = self.sink.take()?;
		if output.time != time {
			return Err(Error::Output("decoded picture time"));
		}
		let Some(pixels) = output.pixels else {
			return Ok(None);
		};
		if pixels.range() != self.range {
			return Err(Error::Layout);
		}
		Ok(Some(DecodedFrame { timestamp, pixels }))
	}
}

unsafe extern "C-unwind" fn output(
	context: *mut c_void,
	_: *mut c_void,
	status: i32,
	_: VTDecodeInfoFlags,
	image: *mut CVImageBuffer,
	time: CMTime,
	_: CMTime,
) {
	// SAFETY: Session keeps the sink it registered until after invalidation. A non-null
	// image is the requested NV12 CVPixelBuffer, filled by the decoder and borrowed from the callback. Retaining it
	// keeps the decoder's pool from reusing it, so nothing writes to it once it is output.
	unsafe {
		Sink::report(context, |()| {
			check("decode callback", status)?;
			let pixels = NonNull::new(image)
				.map(|image| PixelBuffer::import(CFRetained::retain(image.cast::<CVPixelBuffer>())))
				.transpose()?;
			Ok(Output { time, pixels })
		});
	}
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
