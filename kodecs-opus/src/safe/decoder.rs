//! The decoder, whose streams are in Rattle, behind their allocations.

use super::{Error, SampleRate};
use crate::api::{self, DecodeError, DecodeMode, OpusStream};

/// Decoder output gain, in the signed Q7.8 dB units used by OpusHead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gain(i16);

impl Gain {
	/// No change in level.
	pub const ZERO: Self = Self(0);

	/// Use the OpusHead output gain directly (256 means +1 dB).
	pub const fn from_q7_8(raw: i16) -> Self {
		Self(raw)
	}

	/// Gain in units of 1/256 dB.
	pub const fn q7_8(self) -> i16 {
		self.0
	}

	/// Round to the nearest 1/256 dB, with ties away from zero.
	/// Reject non-finite values and levels outside -128 to +127.99609375 dB.
	pub fn from_db(db: f32) -> Result<Self, Error> {
		let raw = db * 256.0;
		if !(f32::from(i16::MIN)..=f32::from(i16::MAX)).contains(&raw) {
			return Err(Error::BadArg);
		}
		Ok(Self(raw.round() as i16))
	}
}

/// How a multistream packet's Opus streams map to output channels (RFC 7845 §5.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
	streams: u8,
	coupled: u8,
	table: Vec<u8>,
}

impl Mapping {
	/// One mono stream and one output channel.
	pub fn mono() -> Self {
		Self {
			streams: 1,
			coupled: 0,
			table: vec![0],
		}
	}

	/// One coupled stream, left then right.
	pub fn stereo() -> Self {
		Self {
			streams: 1,
			coupled: 1,
			table: vec![0, 1],
		}
	}

	/// Map 1 to 255 decoded channels to 1 to 255 output channels.
	/// The first `coupled` of `streams` are stereo. Each table entry selects
	/// a zero-based decoded channel (stereo pairs first, then mono), or 255 for silence.
	pub fn new(streams: u8, coupled: u8, table: Vec<u8>) -> Result<Self, Error> {
		if !api::valid_mapping(streams, coupled, &table) {
			return Err(Error::BadArg);
		}
		Ok(Self {
			streams,
			coupled,
			table,
		})
	}

	/// Opus streams in each packet.
	pub fn streams(&self) -> u8 {
		self.streams
	}

	/// Number of leading stereo streams.
	pub fn coupled(&self) -> u8 {
		self.coupled
	}

	/// Output channels per interleaved sample.
	pub fn channels(&self) -> usize {
		self.table.len()
	}

	/// Source channel for each output channel, or 255 for silence.
	pub fn table(&self) -> &[u8] {
		&self.table
	}
}

/// An Opus decoder for any channel mapping, mono and stereo included.
///
/// ```
/// use kodecs_opus::{Decoder, Gain, Mapping, SampleRate};
/// let mapping = Mapping::stereo();
/// let mut decoder = Decoder::new(SampleRate::Hz48000, &mapping)?;
/// decoder.set_gain(Gain::from_db(-3.0)?);
/// let mut pcm = [0.0; 5760 * 2];
/// // Conceal just the missing 20 ms, even though the buffer holds 120 ms.
/// let samples = decoder.conceal_float(&mut pcm[..960 * 2])?;
/// assert_eq!(samples, 960);
/// # Ok::<(), kodecs_opus::Error>(())
/// ```
pub struct Decoder {
	rate: SampleRate,
	streams: Vec<OpusStream>,
	table: Vec<u8>,
	/// One stream's PCM, sized for the longest packet.
	scratch: Vec<f32>,
}

impl Decoder {
	/// Decode to the output channels in `mapping` at `rate`.
	/// Use [`Mapping::mono`] or [`Mapping::stereo`] for a single stream.
	pub fn new(rate: SampleRate, mapping: &Mapping) -> Result<Self, Error> {
		let streams = usize::from(mapping.streams);
		let coupled = usize::from(mapping.coupled);
		let mut decoders = Vec::new();
		decoders.try_reserve_exact(streams).map_err(|_| Error::AllocFail)?;
		for index in 0..streams {
			decoders.push(api::opus_stream(rate, index < coupled));
		}
		// One stream's samples of the longest packet, 120 ms, so no decode allocates.
		let mut scratch = Vec::new();
		let scratch_len = rate.hz() as usize * 3 / 25 * if coupled > 0 { 2 } else { 1 };
		scratch.try_reserve_exact(scratch_len).map_err(|_| Error::AllocFail)?;
		scratch.resize(scratch_len, 0.0);
		Ok(Self {
			rate,
			streams: decoders,
			table: mapping.table.clone(),
			scratch,
		})
	}

	/// Number of interleaved output channels.
	pub fn channels(&self) -> usize {
		self.table.len()
	}

	/// Output sample rate.
	pub fn sample_rate(&self) -> SampleRate {
		self.rate
	}

	/// Scale the output starting with the next call. Resets keep the gain.
	pub fn set_gain(&mut self, gain: Gain) {
		for stream in &mut self.streams {
			stream.set_gain(gain.q7_8());
		}
	}

	/// Decode a nonempty packet into unclipped interleaved PCM, returning samples per channel.
	/// The buffer must hold the whole packet and end on a channel boundary.
	/// Samples beyond the packet stay untouched. An empty packet returns [`Error::InvalidPacket`].
	/// For a lost packet, use [`Self::conceal_float`] or [`Self::decode_fec_float`].
	pub fn decode_float(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.floats(packet, pcm, DecodeMode::Decode)
	}

	/// Decode to interleaved signed 16-bit PCM, returning samples per channel.
	///
	/// Packet loss and buffer sizes follow [`Self::decode_float`]. Soft clipping
	/// carries across received packets until a reset or a received float decode.
	pub fn decode(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.integers(packet, pcm, DecodeMode::Decode)
	}

	/// Conceal a lost interval, filling `pcm` and returning samples per channel.
	/// Supply exactly the missing audio's interleaved length, a positive multiple
	/// of 2.5 ms up to 120 ms. Split longer gaps across calls.
	pub fn conceal(&mut self, pcm: &mut [i16]) -> Result<usize, Error> {
		self.integers(&[], pcm, DecodeMode::Conceal)
	}

	/// Conceal a lost interval as interleaved floats. See [`Self::conceal`].
	pub fn conceal_float(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
		self.floats(&[], pcm, DecodeMode::Conceal)
	}

	/// Recover the missing interval immediately before `next_packet` into signed PCM.
	/// Size the output to the gap (a multiple of 2.5 ms, up to 120 ms). Earlier
	/// losses and unavailable redundancy use concealment. Decode the carrier normally next.
	/// Like libopus, a multistream decoder requires room for the whole carrier.
	/// Returns the number of samples written per channel.
	///
	/// An empty carrier returns [`Error::InvalidPacket`]. The same exact buffer
	/// length requirements as [`Self::conceal`] apply.
	///
	/// ```
	/// use kodecs_opus::{Application, Channels, Decoder, Encoder, InbandFec, Mapping, SampleRate};
	///
	/// let mut sender = Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Voip)?;
	/// sender.set_bitrate(std::num::NonZeroU32::new(32_000).unwrap())?;
	/// sender.set_inband_fec(InbandFec::On);
	/// sender.set_packet_loss_perc(10)?;
	/// let mut packet = [0; 4000];
	/// // The first 20 ms packet is lost.
	/// sender.encode(&[0; 960], &mut packet)?;
	/// let len = sender.encode(&[0; 960], &mut packet)?;
	/// let next = &packet[..len];
	/// let mut receiver = Decoder::new(SampleRate::Hz48000, &Mapping::mono())?;
	/// let mut audio = [0; 1920];
	/// receiver.decode_fec(next, &mut audio[..960])?;
	/// receiver.decode(next, &mut audio[960..])?;
	/// # Ok::<(), kodecs_opus::Error>(())
	/// ```
	pub fn decode_fec(&mut self, next_packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.integers(next_packet, pcm, DecodeMode::Fec)
	}

	/// Recover a missing interval as interleaved floats. See [`Self::decode_fec`].
	pub fn decode_fec_float(&mut self, next_packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.floats(next_packet, pcm, DecodeMode::Fec)
	}

	fn floats(&mut self, packet: &[u8], pcm: &mut [f32], mode: DecodeMode) -> Result<usize, Error> {
		let Self {
			rate,
			streams,
			table,
			scratch,
		} = self;
		api::decode_floats(streams, *rate, table, scratch, packet, pcm, mode).map_err(error)
	}

	fn integers(&mut self, packet: &[u8], pcm: &mut [i16], mode: DecodeMode) -> Result<usize, Error> {
		let Self {
			rate,
			streams,
			table,
			scratch,
		} = self;
		api::decode_integers(streams, *rate, table, scratch, packet, pcm, mode).map_err(error)
	}

	/// The XOR of the streams' final ranges. For normal decoding this matches
	/// the encoder's `OPUS_GET_FINAL_RANGE`. A lost packet contributes zero.
	/// Like libopus, an FEC decode can report a nonzero range even when the
	/// carrier has no redundancy. Use [`super::packet::has_lbrr`] for inspection.
	pub fn final_range(&self) -> u32 {
		self.streams
			.iter()
			.fold(0, |range, stream| range ^ stream.final_range())
	}

	/// Forget all history, as if newly created, keeping the gain.
	pub fn reset(&mut self) {
		for stream in &mut self.streams {
			stream.reset();
		}
	}
}

fn error(error: DecodeError) -> Error {
	match error {
		DecodeError::BadArg => Error::BadArg,
		DecodeError::BufferTooSmall => Error::BufferTooSmall,
		DecodeError::Internal => Error::Internal,
		DecodeError::InvalidPacket => Error::InvalidPacket,
	}
}

#[cfg(test)]
mod test;
