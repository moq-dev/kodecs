//! A single-stream decoder for SILK-only packets, staged so the C reference harness can check
//! the SILK port before the full Opus decoder lands. It follows libopus 1.6.1's
//! `opus_multistream_decode_float` for one family 0 stream at gain 0, which never soft clips.
//! Copyright (c) 2010-2011 Xiph.Org Foundation, Skype Limited.

use super::packet::{Bandwidth, Mode, Packet, SampleRate};
use super::{range, silk, Error};

/// Decodes one mono or stereo stream of SILK-only packets to float.
///
/// DTX packets, CELT redundancy, and hybrid or CELT packets return [`Error::Unimplemented`].
/// A packet with CELT redundancy is refused only after SILK decodes it, so the decoder no longer
/// matches libopus after that error.
#[derive(Clone)]
pub struct SilkOnlyDecoder {
	rate: SampleRate,
	channels: usize,
	silk: silk::Decoder,
	/// The last packet's per-frame duration, which a loss conceals at most.
	frame_size: usize,
	stream_channels: usize,
	internal_rate: i32,
	/// Whether a packet has decoded, giving losses a mode to conceal.
	decoded: bool,
}

impl SilkOnlyDecoder {
	/// A decoder to `channels` (1 or 2) at `sample_rate`.
	pub fn new(sample_rate: u32, channels: u8) -> Result<Self, Error> {
		let rate = SampleRate::try_from(sample_rate)?;
		if !(1..=2).contains(&channels) {
			return Err(Error::BadArg);
		}
		Ok(Self {
			rate,
			channels: channels.into(),
			silk: silk::Decoder::new(),
			frame_size: rate as usize / 400,
			stream_channels: channels.into(),
			internal_rate: 16000,
			decoded: false,
		})
	}

	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	///
	/// An empty `packet` was lost, and conceals as many samples as `pcm` holds.
	pub fn decode_float(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		let fs = self.rate as usize;
		let frame_size = (pcm.len() / self.channels).min(fs / 25 * 3);
		if frame_size == 0 {
			return Err(Error::BadArg);
		}
		let pcm = &mut pcm[..frame_size * self.channels];
		if packet.is_empty() {
			return self.conceal(pcm);
		}

		let parsed = Packet::parse(packet)?;
		let toc = parsed.toc();
		let packet_frame_size = toc.samples_per_frame(self.rate);
		if parsed.frames().len() * packet_frame_size > frame_size {
			return Err(Error::BufferTooSmall);
		}
		if toc.mode() != Mode::Silk {
			return Err(Error::Unimplemented);
		}
		// A frame of one byte or less is DTX, which the full decoder will dispatch. Refuse it
		// before touching state, so a later loss conceals as libopus does.
		if parsed.frames().any(|frame| frame.len() <= 1) {
			return Err(Error::Unimplemented);
		}
		self.frame_size = packet_frame_size;
		self.stream_channels = toc.channels();
		self.internal_rate = match toc.bandwidth() {
			Bandwidth::Narrow => 8000,
			Bandwidth::Medium => 12000,
			_ => 16000,
		};

		let mut written = 0;
		for frame in parsed.frames() {
			let out = &mut pcm[written * self.channels..];
			written += self.decode_frame(Some(frame), out, frame_size - written)?;
		}
		Ok(written)
	}

	/// Conceal `pcm`, which must hold a whole number of 2.5 ms frames.
	fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
		let frame_size = pcm.len() / self.channels;
		if !frame_size.is_multiple_of(self.rate as usize / 400) {
			return Err(Error::BadArg);
		}
		let mut written = 0;
		while written < frame_size {
			let out = &mut pcm[written * self.channels..];
			written += self.decode_frame(None, out, frame_size - written)?;
		}
		Ok(written)
	}

	/// Decode one Opus frame, or conceal up to `frame_size` samples when `data` is `None`.
	fn decode_frame(&mut self, data: Option<&[u8]>, pcm: &mut [f32], frame_size: usize) -> Result<usize, Error> {
		let fs = self.rate as usize;
		let (f20, f10) = (fs / 50, fs / 100);
		if frame_size < f10 / 4 {
			return Err(Error::BufferTooSmall);
		}
		let frame_size = frame_size.min(fs / 25 * 3);
		let audio_size = match data {
			Some(_) => self.frame_size,
			None => {
				let frame_size = frame_size.min(self.frame_size);
				if !self.decoded {
					pcm[..frame_size * self.channels].fill(0.0);
					return Ok(frame_size);
				}
				// Concealment runs in pieces of at most 20 ms.
				if frame_size > f20 {
					let mut remaining = frame_size;
					let mut offset = 0;
					while remaining > 0 {
						let written = self.decode_frame(None, &mut pcm[offset..], remaining.min(f20))?;
						offset += written * self.channels;
						remaining -= written;
					}
					return Ok(frame_size);
				}
				if frame_size < f20 && frame_size > f10 {
					f10
				} else {
					frame_size
				}
			}
		};
		if audio_size > frame_size {
			return Err(Error::BadArg);
		}

		let control = silk::Control {
			api_channels: self.channels,
			internal_channels: self.stream_channels,
			api_rate: fs as i32,
			internal_rate: self.internal_rate,
			payload_ms: (1000 * audio_size / fs).max(10) as u32,
		};
		// SILK conceals no less than 10 ms.
		let mut scratch = [0.0f32; 2 * 480];
		let too_small = audio_size < f10;
		let out: &mut [f32] = if too_small { &mut scratch } else { pcm };

		let mut range = data.map(range::Decoder::new);
		let mut decoded = 0;
		while decoded < audio_size {
			let frame = self.silk.decode(
				&control,
				decoded == 0,
				range.as_mut(),
				&mut out[decoded * self.channels..],
			);
			let frame = match (frame, data) {
				(Ok(frame), _) => frame,
				// A concealment failure is not fatal.
				(Err(_), None) => {
					out[decoded * self.channels..audio_size * self.channels].fill(0.0);
					audio_size - decoded
				}
				(Err(_), Some(_)) => return Err(Error::Internal),
			};
			decoded += frame;
		}
		if too_small {
			pcm[..audio_size * self.channels].copy_from_slice(&scratch[..audio_size * self.channels]);
		}

		if let (Some(data), Some(range)) = (data, &range) {
			// Leftover bits code CELT redundancy, which needs the CELT decoder.
			if range.tell() + 17 <= 8 * data.len() as u32 {
				return Err(Error::Unimplemented);
			}
		}
		self.decoded = true;
		Ok(audio_size)
	}
}
