use std::ffi::c_void;
use std::num::NonZeroUsize;
use std::ptr::{self, NonNull};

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

	/// Set the maximum outstanding submissions before opening the session.
	/// The decoder can additionally hold up to 16 pictures for presentation.
	pub fn set_pipeline_depth(&mut self, depth: NonZeroUsize) -> Result<(), Error> {
		self.0.set_pipeline_depth(depth)
	}

	/// Submit one Annex B access unit in decode order. Headers may arrive
	/// separately. A random-access timestamp before a prior submission starts
	/// a new timeline. [Error::Full] consumes nothing. Other errors close the
	/// active session and require random access to resume. A pending error
	/// from a replaced sequence is reported by [Self::receive].
	pub fn submit(&mut self, access_unit: &[u8], timestamp: u64) -> Result<(), Error> {
		self.0.submit(access_unit, timestamp)
	}

	/// Take a presentation-ready picture without waiting. The SPS determines
	/// reorder depth unless the decoder was opened with [Self::low_delay].
	/// Callback errors fence outstanding work. Earlier pictures are retained,
	/// and dependent pictures are suppressed until successful random access.
	pub fn receive(&mut self) -> Result<Option<DecodedFrame>, Error> {
		self.0.receive()
	}

	/// Wait for all submitted units and make every held picture available
	/// through [Self::receive]. References are retained for continuous playback.
	/// Before a forward seek to an HEVC CRA, submit an end-of-sequence NAL
	/// or open a new decoder so leading RASL pictures are skipped.
	pub fn flush(&mut self) -> Result<(), Error> {
		self.0.flush()
	}
}

type Sink = sink::Sink<Range, DecodedFrame>;

struct Session {
	raw: CFRetained<VTDecompressionSession>,
	invalidated: bool,
	format: CFRetained<CMFormatDescription>,
	/// The callback context, which outlives `raw`'s last callback.
	sink: Sink,
}

impl Drop for Session {
	fn drop(&mut self) {
		if self.invalidated {
			return;
		}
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

	fn open(codec: Codec, sets: &ParameterSets, range: Range, depth: usize) -> Result<Self, Error> {
		let format = description(codec, &sets.ordered()?)?;
		let sink = Sink::new(range, depth)?;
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
			sink,
			invalidated: false,
		};
		let using_hardware = CFString::from_static_str("UsingHardwareAcceleratedVideoDecoder");
		require_hardware(&session.raw, &using_hardware)?;
		Ok(session)
	}

	fn sink(&self) -> &Sink {
		&self.sink
	}

	fn submit(&mut self, bytes: &[u8], timestamp: u64, token: *mut c_void) -> Result<(), Error> {
		let buffer = sample(bytes, &self.format, pts(timestamp))?;
		// SAFETY: the sample owns a copy of the input. VT retains it as needed
		// and echoes the opaque token. The sink survives through invalidation.
		check("VTDecompressionSessionDecodeFrame", unsafe {
			self.raw.decode_frame(
				&buffer,
				VTDecodeFrameFlags::Frame_EnableAsynchronousDecompression,
				token,
				ptr::null_mut(),
			)
		})
	}

	fn wait(&mut self) -> Result<(), Error> {
		// SAFETY: only waits for the live session's outstanding callbacks.
		let result = check("VTDecompressionSessionWaitForAsynchronousFrames", unsafe {
			self.raw.wait_for_asynchronous_frames()
		});
		if result.is_err() {
			// SAFETY: tear down before collecting any outstanding successes.
			// Stream will not reuse this session after a failed wait.
			unsafe { self.raw.invalidate() };
			self.invalidated = true;
		}
		result
	}
}

fn pts(timestamp: u64) -> CMTime {
	// SAFETY: the session echoes even negative times at this positive scale.
	unsafe { CMTime::new(timestamp.cast_signed(), 1_000_000) }
}

unsafe extern "C-unwind" fn output(
	context: *mut c_void,
	token: *mut c_void,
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
		Sink::report(context, token, |&range, timestamp| {
			check("decode callback", status)?;
			if time != pts(timestamp) {
				return Err(Error::Output("decoded picture time"));
			}
			let Some(image) = NonNull::new(image) else {
				return Ok((None, false));
			};
			let pixels = PixelBuffer::import(CFRetained::retain(image.cast::<CVPixelBuffer>()))?;
			if pixels.range() != range {
				return Err(Error::Layout);
			}
			Ok((Some(DecodedFrame { timestamp, pixels }), false))
		});
	}
}

fn description(codec: Codec, sets: &[&[u8]]) -> Result<CFRetained<CMFormatDescription>, Error> {
	let mut pointers = Vec::new();
	let mut sizes = Vec::new();
	pointers.try_reserve_exact(sets.len()).map_err(|_| Error::OutOfMemory)?;
	sizes.try_reserve_exact(sets.len()).map_err(|_| Error::OutOfMemory)?;
	for &set in sets {
		pointers.push(NonNull::from(set).cast::<u8>());
		sizes.push(set.len());
	}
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
