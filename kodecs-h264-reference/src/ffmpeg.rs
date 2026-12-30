//! FFmpeg's H.264 and H.265 decoders, through the system libavcodec.

use std::ffi::{CStr, c_int};
use std::ptr;

use kodecs_h264_harness::{Decoder, Error, Picture, Plane, Result};

use crate::sys;

/// An FFmpeg decoder on one thread.
pub struct Ffmpeg {
	decoder: Context,
	frame: Frame,
	strict: bool,
}

impl Ffmpeg {
	/// Creates a decoder that conceals errors, as FFmpeg does by default.
	pub fn new() -> Result<Self> {
		Self::open(sys::AVCodecID_AV_CODEC_ID_H264, false, false)
	}

	/// Creates a decoder that fails on any error it detects instead of concealing it, as a
	/// reference must to say a stream decoded cleanly.
	pub fn strict() -> Result<Self> {
		Self::open(sys::AVCodecID_AV_CODEC_ID_H264, true, false)
	}

	/// Creates a strict H.265 decoder that leaves out the in-loop filters and the cropping, so that
	/// its pictures hold the samples intra prediction reads. Those of inter prediction drift.
	pub fn h265_unfiltered() -> Result<Self> {
		Self::open(sys::AVCodecID_AV_CODEC_ID_HEVC, true, true)
	}

	fn open(codec: sys::AVCodecID, strict: bool, unfiltered: bool) -> Result<Self> {
		// Keep stderr quiet without suppressing warnings the HEVC parser checks.
		crate::h265::hook_log();
		// SAFETY: the codec id is valid and FFmpeg owns the static descriptor.
		let codec = unsafe { sys::avcodec_find_decoder(codec) };
		if codec.is_null() {
			return Err(Error::Decoder("FFmpeg lacks the decoder".into()));
		}
		// SAFETY: codec is the descriptor returned above.
		let decoder = unsafe { Context::new(codec) }?;
		// SAFETY: the context is exclusively ours, unopened, and allocated for this codec.
		unsafe {
			let raw = decoder.0;
			(*raw).thread_type = 0;
			(*raw).thread_count = 1;
			// Strict compliance holds pictures back as the SPS's DPB allows, outputting them in
			// order where the default guesses the reorder depth and outputs some too early.
			(*raw).strict_std_compliance = sys::FF_COMPLIANCE_STRICT as c_int;
			// Crop exactly as the SPS says, where the default rounds a left crop to alignment.
			(*raw).flags |= sys::AV_CODEC_FLAG_UNALIGNED as c_int;
			if unfiltered {
				(*raw).skip_loop_filter = sys::AVDiscard_AVDISCARD_ALL;
				(*raw).apply_cropping = 0;
			}
			if strict {
				(*raw).err_recognition = (sys::AV_EF_EXPLODE
					| sys::AV_EF_BITSTREAM
					| sys::AV_EF_BUFFER
					| sys::AV_EF_CAREFUL
					| sys::AV_EF_CRCCHECK) as c_int;
			}
			if unfiltered {
				// The picture hashes in the stream are of filtered pictures.
				(*raw).err_recognition &= !(sys::AV_EF_CRCCHECK as c_int);
			}
			check(sys::avcodec_open2(raw, codec, ptr::null_mut()))?;
		}
		// SAFETY: av_frame_alloc returns a new owned frame or null.
		let frame = Frame(unsafe { sys::av_frame_alloc() });
		if frame.0.is_null() {
			return Err(Error::Decoder("allocating an FFmpeg frame failed".into()));
		}
		Ok(Self { decoder, frame, strict })
	}
}

impl Decoder for Ffmpeg {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		let size = c_int::try_from(au.len()).map_err(|_| Error::Unsupported("an access unit over 2 GiB".into()))?;
		let pts = i64::try_from(id).map_err(|_| Error::Unsupported("picture id exceeds FFmpeg's PTS range".into()))?;
		// SAFETY: av_packet_alloc returns a new owned packet or null.
		let packet = Packet(unsafe { sys::av_packet_alloc() });
		if packet.0.is_null() {
			return Err(Error::Decoder("allocating an FFmpeg packet failed".into()));
		}
		// SAFETY: av_new_packet supplies size writable bytes plus FFmpeg's zero padding.
		// The decoder takes its own reference if it keeps the packet's data.
		unsafe {
			check(sys::av_new_packet(packet.0, size))?;
			ptr::copy_nonoverlapping(au.as_ptr(), (*packet.0).data, au.len());
			(*packet.0).pts = pts;
			check(sys::avcodec_send_packet(self.decoder.0, packet.0))
		}
	}

	fn flush(&mut self) -> Result<()> {
		// SAFETY: a null packet signals end of stream to the open decoder.
		check(unsafe { sys::avcodec_send_packet(self.decoder.0, ptr::null()) })
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		// SAFETY: the open decoder and the reusable frame are exclusively ours.
		match unsafe { sys::avcodec_receive_frame(self.decoder.0, self.frame.0) } {
			sys::AVERROR_END | sys::AVERROR_AGAIN => return Ok(None),
			code => check(code)?,
		}
		// SAFETY: receive_frame succeeded and the frame remains ours until the next call.
		let frame = unsafe { &*self.frame.0 };
		// A concealed picture, such as one predicted from a missing reference, may only be marked.
		if self.strict && (frame.flags & sys::AV_FRAME_FLAG_CORRUPT as c_int != 0 || frame.decode_error_flags != 0) {
			return Err(Error::Decoder("FFmpeg output a damaged picture".into()));
		}
		if !matches!(
			frame.format,
			sys::AVPixelFormat_AV_PIX_FMT_YUV420P | sys::AVPixelFormat_AV_PIX_FMT_YUVJ420P
		) {
			return Err(Error::Unsupported(format!(
				"FFmpeg output pixel format {}",
				frame.format
			)));
		}
		let id = u64::try_from(frame.pts)
			.map_err(|_| Error::Unsupported("FFmpeg output a picture without its id".into()))?;
		if frame.width <= 0 || frame.height <= 0 {
			return Err(Error::Unsupported("FFmpeg output an empty picture".into()));
		}
		let (width, height) = (frame.width as usize, frame.height as usize);
		let plane = |index: usize| -> Result<Plane<'_>> {
			let (cols, rows) = if index == 0 {
				(width, height)
			} else {
				(width.div_ceil(2), height.div_ceil(2))
			};
			if frame.data[index].is_null() || frame.linesize[index] < cols as c_int {
				return Err(Error::Unsupported("invalid FFmpeg plane or stride".into()));
			}
			let stride = frame.linesize[index] as usize;
			// End at the last sample, since cropping may have advanced the plane pointer.
			let len = (rows - 1)
				.checked_mul(stride)
				.and_then(|n| n.checked_add(cols))
				.filter(|&n| n <= isize::MAX as usize)
				.ok_or_else(|| Error::Unsupported("FFmpeg plane too large".into()))?;
			// SAFETY: the decoded 8-bit 4:2:0 frame owns these rows until another receive
			// or drop, both excluded by the returned picture's borrow of self.
			let data = unsafe { std::slice::from_raw_parts(frame.data[index], len) };
			Ok(Plane { data, stride })
		};
		Ok(Some(Picture {
			id,
			width,
			height,
			planes: [plane(0)?, plane(1)?, plane(2)?],
		}))
	}
}

pub(crate) struct Context(pub(crate) *mut sys::AVCodecContext);

impl Context {
	/// SAFETY: codec must be null for a parser or a live FFmpeg descriptor.
	pub(crate) unsafe fn new(codec: *const sys::AVCodec) -> Result<Self> {
		// SAFETY: the caller supplies a valid codec or null.
		let context = unsafe { sys::avcodec_alloc_context3(codec) };
		if context.is_null() {
			return Err(Error::Decoder("allocating an FFmpeg context failed".into()));
		}
		Ok(Self(context))
	}
}

impl Drop for Context {
	fn drop(&mut self) {
		// SAFETY: frees our context whether or not opening it succeeded.
		unsafe { sys::avcodec_free_context(&mut self.0) }
	}
}

struct Frame(*mut sys::AVFrame);

impl Drop for Frame {
	fn drop(&mut self) {
		// SAFETY: frees our frame and its buffer references, or does nothing for null.
		unsafe { sys::av_frame_free(&mut self.0) }
	}
}

struct Packet(*mut sys::AVPacket);

impl Drop for Packet {
	fn drop(&mut self) {
		// SAFETY: frees our packet and its payload, or does nothing for null.
		unsafe { sys::av_packet_free(&mut self.0) }
	}
}

fn check(code: c_int) -> Result<()> {
	if code >= 0 {
		return Ok(());
	}
	let mut buf = [0; sys::AV_ERROR_MAX_STRING_SIZE as usize];
	// SAFETY: av_strerror writes a terminated string into the supplied buffer even for unknown codes.
	let message = unsafe {
		sys::av_strerror(code, buf.as_mut_ptr(), buf.len());
		CStr::from_ptr(buf.as_ptr())
	};
	Err(Error::Decoder(
		format!("FFmpeg: {} ({code})", message.to_string_lossy()).into(),
	))
}
