//! The encoder, which is in Rattle, behind its allocation.

use std::num::NonZeroU32;

use super::{Error, SampleRate, heap_array};
use crate::api::{self, OpusApplication, OpusEncodeError, OpusEncoder, OpusFec, OpusSignal};

/// Channel layout of the interleaved encoder input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
	Mono,
	Stereo,
}

/// What an [`Encoder`] tunes for, fixed when it is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Application {
	/// Speech intelligibility.
	Voip,
	/// Faithfulness to the input, for music and mixed content.
	Audio,
}

/// A hint about the input, which biases the encoder's mode decisions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Signal {
	/// No hint: the encoder classifies the input itself.
	#[default]
	Auto,
	/// The input is mostly speech.
	Voice,
	/// The input is mostly music.
	Music,
}

/// Policy for redundant SILK audio in the following packet (`OPUS_SET_INBAND_FEC`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum InbandFec {
	/// Never request redundancy.
	#[default]
	Off = 0,
	/// Permit switching to a speech mode to protect against loss.
	On = 1,
	/// Avoid forcing a speech mode for strongly musical input.
	ExceptMusic = 2,
}

/// The input's resolution: the float API's `MAX_ENCODING_DEPTH`.
const LSB_DEPTH: u32 = 24;
/// The most samples that a packet codes: 120 ms of both channels at 48 kHz.
const MAX_INPUT: usize = 2 * 5760;

/// A mono or stereo Opus encoder.
///
/// ```
/// use kodecs_opus::{Application, Channels, Encoder, SampleRate};
/// let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)?;
/// let pcm = [0i16; 960 * 2];
/// let mut packet = [0; 1276];
/// let len = encoder.encode(&pcm, &mut packet)?;
/// assert!(len > 0);
/// # Ok::<(), kodecs_opus::Error>(())
/// ```
pub struct Encoder {
	state: Box<[OpusEncoder; 1]>,
	/// Conversion storage allocated only for signed 16-bit input.
	input: Vec<f32>,
}

impl Encoder {
	/// Encode interleaved mono or stereo audio at `rate`.
	pub fn new(rate: SampleRate, channels: Channels, application: Application) -> Result<Self, Error> {
		let application = match application {
			Application::Voip => OpusApplication::Voip,
			Application::Audio => OpusApplication::Audio,
		};
		Ok(Self {
			state: heap_array(|| api::opus_encoder(rate, channels == Channels::Stereo, application))?,
			input: Vec::new(),
		})
	}

	/// The target bitrate in bits per second.
	pub fn bitrate(&self) -> u32 {
		self.state[0].bitrate() as u32
	}

	/// Target bits per second, clamped to at least 500 and at most 750,000
	/// times the channel count. Values above `i32::MAX` return [`Error::BadArg`].
	pub fn set_bitrate(&mut self, bitrate: NonZeroU32) -> Result<(), Error> {
		let bitrate = i32::try_from(bitrate.get()).map_err(|_| Error::BadArg)?;
		self.state[0].set_bitrate(bitrate);
		Ok(())
	}

	/// Hint what the input is.
	pub fn set_signal(&mut self, signal: Signal) {
		self.state[0].set_signal(match signal {
			Signal::Auto => OpusSignal::Auto,
			Signal::Voice => OpusSignal::Voice,
			Signal::Music => OpusSignal::Music,
		});
	}

	/// Turn discontinuous transmission on or off: when on, silence codes as
	/// occasional keep-alive packets instead of full frames.
	pub fn set_dtx(&mut self, dtx: bool) {
		self.state[0].set_dtx(dtx);
	}

	/// Whether the last packet encoded was discontinuous transmission.
	pub fn in_dtx(&self) -> bool {
		self.state[0].in_dtx()
	}

	/// The range coder's state after the last packet, as `OPUS_GET_FINAL_RANGE` reports it: a
	/// decoder's [`Decoder::final_range`](crate::Decoder::final_range) after that packet matches.
	/// 0 when the packet carries no coded frame, such as under DTX.
	pub fn final_range(&self) -> u32 {
		self.state[0].final_range()
	}

	/// Samples per channel the encoder delays its input by, at its sample rate.
	/// To align a recording, pad the input with at least this much silence to a packet
	/// boundary, then skip this many samples per channel once at the start of the output.
	pub fn lookahead(&self) -> usize {
		self.state[0].lookahead()
	}

	/// Request in-band redundancy. Set an expected loss percentage as well.
	pub fn set_inband_fec(&mut self, mode: InbandFec) {
		self.state[0].set_inband_fec(match mode {
			InbandFec::Off => OpusFec::Off,
			InbandFec::On => OpusFec::On,
			InbandFec::ExceptMusic => OpusFec::ExceptMusic,
		});
	}

	/// Set estimated network loss in percent, from 0 (default) through 100.
	/// This also tunes CELT when FEC is off. Larger values return [`Error::BadArg`].
	pub fn set_packet_loss_perc(&mut self, percent: u8) -> Result<(), Error> {
		if percent > 100 {
			return Err(Error::BadArg);
		}
		self.state[0].set_packet_loss(percent);
		Ok(())
	}

	/// Reset codec history, keeping settings and libopus's FEC rate hysteresis.
	pub fn reset(&mut self) {
		self.state[0].reset();
	}

	/// Encode one frame of interleaved `pcm` into `packet`, returning the packet's length.
	///
	/// The frame is `pcm.len()` divided by the channel count, and must be 2.5, 5,
	/// 10, 20, 40, 60, 80, 100, or 120 ms long. One coded frame
	/// carries at most 1275 payload bytes. Longer inputs may pack multiple frames
	/// into a packet. A 4000-byte buffer is common, and `1276 * 6` bytes gives
	/// the encoder its full packet budget.
	pub fn encode_float(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		self.state[0].encode(pcm, packet, LSB_DEPTH).map_err(error)
	}

	/// Encode one interleaved signed 16-bit PCM frame, returning the packet length.
	///
	/// Frame durations follow [`Self::encode_float`]. The first call and longer
	/// frames may grow the conversion buffer, which is reused across resets.
	pub fn encode(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		// Never convert more than the encoder would take.
		if pcm.len() > MAX_INPUT {
			return Err(Error::BadArg);
		}
		self.input.clear();
		self.input.try_reserve_exact(pcm.len()).map_err(|_| Error::AllocFail)?;
		self.input
			.extend(pcm.iter().map(|&sample| f32::from(sample) * (1.0 / 32768.0)));
		self.state[0].encode(&self.input, packet, 16).map_err(error)
	}
}

fn error(error: OpusEncodeError) -> Error {
	match error {
		OpusEncodeError::BadArg => Error::BadArg,
		OpusEncodeError::BufferTooSmall => Error::BufferTooSmall,
		OpusEncodeError::Internal => Error::Internal,
	}
}

#[cfg(test)]
mod test;
