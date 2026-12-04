//! FFmpeg's `h264` decoder, through the system libavcodec.

use ffmpeg_next::{codec, decoder, format::Pixel, frame, threading};

use kodecs_h264_harness::{Decoder, Error, Picture, Plane, Result};

/// An FFmpeg `h264` decoder on one thread.
pub struct Ffmpeg {
	decoder: decoder::Video,
	frame: frame::Video,
	strict: bool,
}

impl Ffmpeg {
	/// Creates a decoder that conceals errors, as FFmpeg does by default.
	pub fn new() -> Result<Self> {
		Self::open(false)
	}

	/// Creates a decoder that fails on any error it detects instead of concealing it, as a
	/// reference must to say a stream decoded cleanly.
	pub fn strict() -> Result<Self> {
		Self::open(true)
	}

	fn open(strict: bool) -> Result<Self> {
		ffmpeg_next::init().map_err(fail)?;
		// Errors come back as results; FFmpeg's log would only repeat them on stderr.
		ffmpeg_next::util::log::set_level(ffmpeg_next::util::log::Level::Quiet);
		let codec = decoder::find(codec::Id::H264).ok_or_else(|| fail(ffmpeg_next::Error::DecoderNotFound))?;
		let mut context = codec::Context::new_with_codec(codec);
		context.set_threading(threading::Config {
			kind: threading::Type::None,
			count: 1,
		});
		// SAFETY: the context is not open yet, so its options are still the caller's to set.
		unsafe {
			use ffmpeg_next::ffi;
			let raw = context.as_mut_ptr();
			// Strict compliance holds pictures back as the SPS's DPB allows, outputting them in
			// order where the default guesses the reorder depth and outputs some too early.
			(*raw).strict_std_compliance = ffi::FF_COMPLIANCE_STRICT;
			// Crop exactly as the SPS says, where the default rounds a left crop to alignment.
			(*raw).flags |= ffi::AV_CODEC_FLAG_UNALIGNED as i32;
			if strict {
				(*raw).err_recognition = ffi::AV_EF_EXPLODE
					| ffi::AV_EF_BITSTREAM
					| ffi::AV_EF_BUFFER
					| ffi::AV_EF_CAREFUL
					| ffi::AV_EF_CRCCHECK;
			}
		}
		Ok(Self {
			decoder: context.decoder().video().map_err(fail)?,
			frame: frame::Video::empty(),
			strict,
		})
	}
}

impl Decoder for Ffmpeg {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		let mut packet = ffmpeg_next::Packet::copy(au);
		packet.set_pts(Some(id as i64));
		self.decoder.send_packet(&packet).map_err(fail)?;
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		self.decoder.send_eof().map_err(fail)?;
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		match self.decoder.receive_frame(&mut self.frame) {
			Ok(()) => {}
			Err(ffmpeg_next::Error::Eof) => return Ok(None),
			Err(ffmpeg_next::Error::Other { errno }) if errno == ffmpeg_next::util::error::EAGAIN => return Ok(None),
			Err(err) => return Err(fail(err)),
		}
		let frame = &self.frame;
		// Even with every error recognized, FFmpeg outputs a picture it concealed, such as one
		// predicted from a missing reference, only marking it.
		// SAFETY: `frame` holds the AVFrame `receive_frame` just filled.
		if self.strict && (frame.is_corrupt() || unsafe { (*frame.as_ptr()).decode_error_flags } != 0) {
			return Err(Error::Decoder("FFmpeg output a damaged picture".into()));
		}
		if !matches!(frame.format(), Pixel::YUV420P | Pixel::YUVJ420P) {
			return Err(Error::Unsupported(format!("FFmpeg output {:?}", frame.format())));
		}
		let plane = |index: usize| Plane {
			data: frame.data(index),
			stride: frame.stride(index),
		};
		let id = frame.pts().and_then(|pts| u64::try_from(pts).ok());
		let id = id.ok_or_else(|| Error::Unsupported("FFmpeg output a picture without its id".into()))?;
		Ok(Some(Picture {
			id,
			width: frame.width() as usize,
			height: frame.height() as usize,
			planes: [plane(0), plane(1), plane(2)],
		}))
	}
}

fn fail(err: ffmpeg_next::Error) -> Error {
	Error::Decoder(Box::new(err))
}
