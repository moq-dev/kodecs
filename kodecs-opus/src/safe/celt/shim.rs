//! A single-stream decoder of CELT-only packets, mirroring libopus's
//! `opus_multistream_decode_float` for one stream with no gain, until the full Opus decoder
//! lands.

use super::decoder::{self, Frame};
use crate::safe::config::{Bandwidth, Mode, SampleRate};
use crate::safe::packet::Packet;
use crate::safe::range;
use crate::safe::Error;

/// A decoder of one Opus stream whose packets are all CELT-only.
pub struct Decoder {
	celt: decoder::Decoder,
	rate: SampleRate,
	channels: usize,
	/// Whether a packet arrived since the last reset; concealment before one outputs silence.
	started: bool,
	/// The last packet's samples per frame, the most one concealment call covers.
	frame_size: usize,
	/// The last packet's coded channels.
	stream_channels: usize,
}

impl Decoder {
	/// A decoder of `channels` (1 or 2) output channels at `sample_rate` Hz.
	pub fn new(sample_rate: u32, channels: usize) -> Result<Self, Error> {
		let rate = SampleRate::try_from(sample_rate)?;
		Ok(Self {
			celt: decoder::Decoder::new(rate, channels)?,
			rate,
			channels,
			started: false,
			frame_size: sample_rate as usize / 400,
			stream_channels: channels,
		})
	}

	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	///
	/// An empty `packet` was lost, and conceals as many samples as `pcm` holds up to 120 ms,
	/// which must be a multiple of 2.5 ms. Packets that are not CELT-only are
	/// [`Error::Unimplemented`].
	pub fn decode_float(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		let rate = self.rate as usize;
		// Bounds the scratch libopus allocates, at 120 ms.
		let frame_size = (pcm.len() / self.channels).min(rate / 25 * 3);
		if frame_size == 0 {
			return Err(Error::BadArg);
		}
		if packet.is_empty() {
			if !frame_size.is_multiple_of(rate / 400) {
				return Err(Error::BadArg);
			}
			let mut done = 0;
			while done < frame_size {
				done += self.conceal(&mut pcm[done * self.channels..], frame_size - done)?;
			}
			return Ok(frame_size);
		}

		let parsed = Packet::parse(packet)?;
		let toc = parsed.toc();
		let samples = toc.samples_per_frame(self.rate);
		if parsed.frames().len() * samples > frame_size {
			return Err(Error::BufferTooSmall);
		}
		if toc.mode() != Mode::Celt {
			return Err(Error::Unimplemented);
		}
		self.frame_size = samples;
		self.stream_channels = toc.channels();
		let end = match toc.bandwidth() {
			Bandwidth::Narrow => 13,
			Bandwidth::Medium | Bandwidth::Wide => 17,
			Bandwidth::SuperWide => 19,
			Bandwidth::Full => 21,
		};
		let mut done = 0;
		for frame in parsed.frames() {
			let out = &mut pcm[done * self.channels..];
			done += if frame.len() <= 1 {
				self.conceal(out, samples)?
			} else {
				self.celt.set_end_band(end);
				self.celt.set_stream_channels(self.stream_channels);
				self.celt.set_start_band(0);
				self.started = true;
				let mut dec = range::Decoder::new(frame);
				self.celt
					.decode(Frame::Coded(&mut dec), out, samples.min(rate / 50), false)?
			};
		}
		Ok(done)
	}

	/// Conceal up to `frame_size` samples, as many as the last packet's frames hold, in the
	/// sizes CELT codes, returning the samples written.
	fn conceal(&mut self, pcm: &mut [f32], frame_size: usize) -> Result<usize, Error> {
		let frame_size = frame_size.min(self.frame_size);
		if !self.started {
			pcm[..frame_size * self.channels].fill(0.0);
			return Ok(frame_size);
		}
		let f20 = self.rate as usize / 50;
		let (f10, f5) = (f20 / 2, f20 / 4);
		if frame_size > f20 {
			let mut done = 0;
			while done < frame_size {
				let size = (frame_size - done).min(f20);
				done += self.conceal_frame(&mut pcm[done * self.channels..], size)?;
			}
			return Ok(frame_size);
		}
		let size = if frame_size < f20 && frame_size > f10 {
			f10
		} else if frame_size > f5 && frame_size < f10 {
			f5
		} else {
			frame_size
		};
		self.conceal_frame(pcm, size)
	}

	fn conceal_frame(&mut self, pcm: &mut [f32], size: usize) -> Result<usize, Error> {
		self.celt.set_stream_channels(self.stream_channels);
		self.celt.set_start_band(0);
		self.celt.decode(Frame::Lost, pcm, size, false)
	}

	/// Forget all history.
	pub fn reset(&mut self) {
		self.celt.reset();
		self.started = false;
		self.frame_size = self.rate as usize / 400;
		self.stream_channels = self.channels;
	}
}
