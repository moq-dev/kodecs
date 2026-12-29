//! Checks kodecs-opus against scalar C libopus bit for bit.
//!
//! Every implementation sits behind the same [`Decode`] and [`Encode`] traits, built from an
//! [`Implementation`], either kodecs-opus or C libopus. [`stream`] generates test streams,
//! including surround encoded by C libopus. [`decode`] applies the same [`Pattern`] of loss
//! or resets to each decoder so their output compares sample for sample.
//!
//! C libopus loads at runtime from the shared libraries the build script compiles (see
//! [`libopus`]), so several builds of libopus 1.6.1 can share one process.
//! WebAssembly has neither, so there kodecs-opus runs alone, against what `examples/parity.rs`
//! recorded.

#[cfg(not(target_arch = "wasm32"))]
pub mod libopus;
pub mod stream;
#[cfg(not(target_arch = "wasm32"))]
pub mod vectors;

#[cfg(all(feature = "fuzz", not(target_arch = "wasm32")))]
pub mod fuzz;

use std::{fmt, num::NonZeroU32};

use kodecs_opus::{Channels, Gain, SampleRate};

pub use kodecs_opus::{Application, Error, InbandFec, Signal};

/// Samples per channel in the longest Opus packet, 120 ms at 48 kHz.
pub const MAX_FRAME: usize = 5760;

/// A decoder, as moq-audio drives one.
pub trait Decode {
	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error>;

	/// Decode like [`Self::decode`], with soft-clipped signed 16-bit output.
	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>;

	/// Conceal the missing interval with float output.
	fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error>;

	/// Conceal the missing interval with signed 16-bit output.
	fn conceal_i16(&mut self, pcm: &mut [i16]) -> Result<usize, Error>;

	/// Decode the preceding gap using in-band FEC, with float output.
	fn decode_fec(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error>;

	/// Decode the preceding gap using in-band FEC, with signed 16-bit output.
	fn decode_fec_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error>;

	/// Forget all history, keeping the gain.
	fn reset(&mut self) -> Result<(), Error>;

	/// Scale the output by `gain` in Q7.8 dB from the next decode on (`OPUS_SET_GAIN`).
	fn set_gain(&mut self, gain: i16) -> Result<(), Error>;

	/// The range coder's state after the last packet (`OPUS_GET_FINAL_RANGE`), which matches
	/// the encoder's for that packet, or 0 when the packet was concealed.
	fn final_range(&self) -> Result<u32, Error>;
}

/// An encoder, as moq-audio drives one.
pub trait Encode {
	/// Encode one frame of interleaved `pcm` into `packet`, returning its length.
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error>;

	/// Encode a single stream like [`Self::encode`], with signed 16-bit input.
	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error>;

	/// Forget all history, keeping every setting.
	fn reset(&mut self) -> Result<(), Error>;

	/// Target `bitrate` bits per second from the next frame on.
	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error>;

	/// Hint what the input is, from the next frame on.
	fn set_signal(&mut self, signal: Signal) -> Result<(), Error>;

	/// Turn discontinuous transmission on or off from the next frame on.
	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error>;

	/// Set the in-band forward error correction policy.
	fn set_inband_fec(&mut self, mode: InbandFec) -> Result<(), Error>;

	/// Set the expected packet loss percentage.
	fn set_packet_loss_perc(&mut self, loss: u8) -> Result<(), Error>;

	/// The bitrate the encoder targets (`OPUS_GET_BITRATE`).
	fn bitrate(&self) -> Result<u32, Error>;

	/// Whether the last packet was discontinuous transmission (`OPUS_GET_IN_DTX`).
	fn in_dtx(&self) -> Result<bool, Error>;

	/// Samples per channel the encoder delays its input by (`OPUS_GET_LOOKAHEAD`).
	fn lookahead(&self) -> Result<usize, Error>;

	/// The range coder's state after the last packet (`OPUS_GET_FINAL_RANGE`), or 0 when it
	/// carries no coded frame.
	fn final_range(&self) -> Result<u32, Error>;
}

/// Raw C arguments, including invalid layouts for differential constructor tests.
/// Only the Rust adapter converts these into a validated [`kodecs_opus::Mapping`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
	pub streams: u8,
	pub coupled: u8,
	pub table: Vec<u8>,
}

impl Mapping {
	pub fn family0(channels: u8) -> Result<Self, Error> {
		let mapping = match channels {
			1 => kodecs_opus::Mapping::mono(),
			2 => kodecs_opus::Mapping::stereo(),
			_ => return Err(Error::BadArg),
		};
		Ok(Self {
			streams: mapping.streams(),
			coupled: mapping.coupled(),
			table: mapping.table().to_vec(),
		})
	}
}

/// What a decoder outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderConfig {
	/// Output samples per second per channel.
	pub sample_rate: u32,
	/// Assignment of decoded streams to output channels.
	pub mapping: Mapping,
	/// Output gain in Q7.8 dB, as an OpusHead carries it.
	pub gain: i16,
}

/// Input format and initial encoder settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderConfig {
	/// Input samples per second per channel.
	pub sample_rate: u32,
	/// 1 or 2, or more for a family 1 surround stream, which only C libopus encodes here.
	pub channels: u8,
	/// Tuning fixed when the encoder opens.
	pub application: Application,
	/// Hint about the input for the encoder's mode selection.
	pub signal: Signal,
	/// Whether to enable discontinuous transmission during silence.
	pub dtx: bool,
	/// Bits per second, for the whole stream.
	pub bitrate: u32,
}

/// A C libopus release this harness loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Version {
	/// The release kodecs-opus ports.
	V1_6_1,
}

impl fmt::Display for Version {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(match self {
			Self::V1_6_1 => "1.6.1",
		})
	}
}

/// An Opus implementation under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Implementation {
	/// Safe Rust libopus 1.6.1.
	KodecsOpus,
	/// C libopus itself, without SIMD, which kodecs-opus matches bit for bit.
	#[cfg(not(target_arch = "wasm32"))]
	Libopus(Version),
	/// C libopus with SIMD and runtime CPU detection, as it ships. Built only on targets whose
	/// SIMD defaults the build script knows. This remains available to benchmarks.
	#[cfg(libopus_simd)]
	LibopusSimd(Version),
}

impl Implementation {
	/// Every implementation, references included.
	pub const ALL: &[Self] = &[
		Self::KodecsOpus,
		#[cfg(not(target_arch = "wasm32"))]
		Self::Libopus(Version::V1_6_1),
		#[cfg(libopus_simd)]
		Self::LibopusSimd(Version::V1_6_1),
	];

	/// Implementations exercised by the exact differential test suites.
	pub const CHECKED: &[Self] = &[Self::KodecsOpus];

	/// The C library this implementation is, if it is one.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn libopus(self) -> Option<&'static libopus::Library> {
		match self {
			Self::KodecsOpus => None,
			Self::Libopus(version) => Some(libopus::Library::load(version, libopus::Build::Scalar)),
			#[cfg(libopus_simd)]
			Self::LibopusSimd(version) => Some(libopus::Library::load(version, libopus::Build::Simd)),
		}
	}

	/// A decoder for `config`.
	pub fn decoder(self, config: &DecoderConfig) -> Result<Box<dyn Decode>, Error> {
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(library) = self.libopus() {
			return Ok(Box::new(library.decoder(config)?));
		}
		let raw = &config.mapping;
		let mapping = kodecs_opus::Mapping::new(raw.streams, raw.coupled, raw.table.clone())?;
		let mut decoder = kodecs_opus::Decoder::new(config.sample_rate.try_into()?, &mapping)?;
		decoder.set_gain(Gain::from_q7_8(config.gain));
		Ok(Box::new(KodecsDecoder(decoder)))
	}

	/// An encoder for `config`.
	pub fn encoder(self, config: &EncoderConfig) -> Result<Box<dyn Encode>, Error> {
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(library) = self.libopus() {
			return Ok(Box::new(library.encoder(config)?));
		}
		let channels = match config.channels {
			1 => Channels::Mono,
			2 => Channels::Stereo,
			_ => return Err(Error::BadArg),
		};
		let mut encoder = KodecsEncoder(kodecs_opus::Encoder::new(
			config.sample_rate.try_into()?,
			channels,
			config.application,
		)?);
		encoder.set_bitrate(config.bitrate)?;
		encoder.set_signal(config.signal)?;
		encoder.set_dtx(config.dtx)?;
		Ok(Box::new(encoder))
	}
}

impl fmt::Display for Implementation {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Self::KodecsOpus => f.write_str("kodecs-opus"),
			#[cfg(not(target_arch = "wasm32"))]
			Self::Libopus(version) => write!(f, "libopus-{version}"),
			#[cfg(libopus_simd)]
			Self::LibopusSimd(version) => write!(f, "libopus-{version}-simd"),
		}
	}
}

struct KodecsDecoder(kodecs_opus::Decoder);

impl Decode for KodecsDecoder {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.decode_float(packet, pcm)
	}

	fn decode_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.0.decode(packet, pcm)
	}

	fn conceal(&mut self, pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.conceal_float(pcm)
	}

	fn conceal_i16(&mut self, pcm: &mut [i16]) -> Result<usize, Error> {
		self.0.conceal(pcm)
	}

	fn decode_fec(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.decode_fec_float(packet, pcm)
	}

	fn decode_fec_i16(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize, Error> {
		self.0.decode_fec(packet, pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		self.0.reset();
		Ok(())
	}

	fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		self.0.set_gain(Gain::from_q7_8(gain));
		Ok(())
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(self.0.final_range())
	}
}

struct KodecsEncoder(kodecs_opus::Encoder);

impl Encode for KodecsEncoder {
	fn encode(&mut self, pcm: &[f32], packet: &mut [u8]) -> Result<usize, Error> {
		self.0.encode_float(pcm, packet)
	}

	fn encode_i16(&mut self, pcm: &[i16], packet: &mut [u8]) -> Result<usize, Error> {
		self.0.encode(pcm, packet)
	}

	fn reset(&mut self) -> Result<(), Error> {
		self.0.reset();
		Ok(())
	}

	fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
		self.0.set_bitrate(NonZeroU32::new(bitrate).ok_or(Error::BadArg)?)
	}

	fn set_signal(&mut self, signal: Signal) -> Result<(), Error> {
		self.0.set_signal(signal);
		Ok(())
	}

	fn set_dtx(&mut self, dtx: bool) -> Result<(), Error> {
		self.0.set_dtx(dtx);
		Ok(())
	}

	fn set_inband_fec(&mut self, mode: InbandFec) -> Result<(), Error> {
		self.0.set_inband_fec(mode);
		Ok(())
	}

	fn set_packet_loss_perc(&mut self, loss: u8) -> Result<(), Error> {
		self.0.set_packet_loss_perc(loss)
	}

	fn bitrate(&self) -> Result<u32, Error> {
		Ok(self.0.bitrate())
	}

	fn in_dtx(&self) -> Result<bool, Error> {
		Ok(self.0.in_dtx())
	}

	fn lookahead(&self) -> Result<usize, Error> {
		Ok(self.0.lookahead())
	}

	fn final_range(&self) -> Result<u32, Error> {
		Ok(self.0.final_range())
	}
}

/// What happens to a stream on its way to the decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pattern {
	/// Every packet arrives.
	Clean,
	/// Isolated packets go missing.
	Single,
	/// Runs of 6 packets go missing.
	Burst,
	/// One run of 10 packets goes missing.
	Long,
	/// The decoder resets halfway, as moq-audio's does on a discontinuity.
	Reset,
	/// The first 3 packets go missing, before the decoder has decoded anything.
	Lead,
}

impl Pattern {
	/// All delivery patterns, including the clean reference.
	pub const ALL: [Self; 6] = [
		Self::Clean,
		Self::Single,
		Self::Burst,
		Self::Long,
		Self::Reset,
		Self::Lead,
	];

	/// Whether the packet at `index` is lost.
	pub fn lost(self, index: usize) -> bool {
		match self {
			Self::Clean | Self::Reset => false,
			Self::Single => index % 9 == 4,
			Self::Burst => (20..26).contains(&index) || (60..66).contains(&index),
			Self::Long => (30..40).contains(&index),
			Self::Lead => index < 3,
		}
	}
}

impl fmt::Display for Pattern {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.write_str(match self {
			Self::Clean => "clean",
			Self::Single => "single",
			Self::Burst => "burst",
			Self::Long => "long",
			Self::Reset => "reset",
			Self::Lead => "lead",
		})
	}
}

/// Decode `packets` through `decoder`, configured as `config`, under `pattern`, as moq-audio
/// does, returning the interleaved output.
///
/// A lost packet conceals as many samples as the last packet that decoded held, or, before any
/// packet decoded, as many as the lost packet spans, which moq-audio knows from timestamps.
pub fn decode(
	decoder: &mut dyn Decode,
	config: &DecoderConfig,
	packets: &[Vec<u8>],
	pattern: Pattern,
) -> Result<Vec<f32>, Error> {
	let channels = config.mapping.table.len();
	let mut out = Vec::new();
	let mut pcm = vec![0.0; MAX_FRAME * channels];
	let mut last = None;
	for (index, packet) in packets.iter().enumerate() {
		if pattern == Pattern::Reset && index == packets.len() / 2 {
			decoder.reset()?;
			last = None;
		}
		let samples = if pattern.lost(index) {
			let span = match last {
				Some(last) => last,
				None => duration(packet, config.sample_rate).ok_or(Error::InvalidPacket)?,
			};
			decoder.conceal(&mut pcm[..span * channels])?
		} else {
			let samples = decoder.decode(packet, &mut pcm)?;
			last = Some(samples);
			samples
		};
		out.extend_from_slice(&pcm[..samples * channels]);
	}
	Ok(out)
}

/// Samples per channel `packet` spans at `sample_rate`, from its first stream's TOC byte and
/// frame count (RFC 6716 §3.2), which every stream of a multistream packet shares.
fn duration(packet: &[u8], sample_rate: u32) -> Option<usize> {
	let frames = match packet.first()? & 3 {
		0 => 1,
		1 | 2 => 2,
		_ => usize::from(packet.get(1)? & 0x3f),
	};
	Some(kodecs_opus::packet::samples_per_frame(packet, SampleRate::try_from(sample_rate).ok()?)? * frames)
}

/// How two decodes of the same stream differ.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Diff {
	/// Samples whose bits differ, counting any length mismatch as differing.
	pub differing: usize,
	/// The index of the first differing sample.
	pub first: Option<usize>,
	/// The largest absolute difference.
	pub max: f32,
	/// The signal to noise ratio in dB of `actual` against `expected`, infinite when equal.
	/// Samples one has past the other's end count as noise.
	pub snr: f64,
}

impl Diff {
	/// Compare `actual` against `expected`.
	pub fn new(expected: &[f32], actual: &[f32]) -> Self {
		let mut diff = Self {
			differing: expected.len().abs_diff(actual.len()),
			..Self::default()
		};
		let (mut signal, mut noise) = (0.0f64, 0.0f64);
		for (index, (&e, &a)) in expected.iter().zip(actual).enumerate() {
			signal += f64::from(e) * f64::from(e);
			noise += (f64::from(e) - f64::from(a)).powi(2);
			if e.to_bits() != a.to_bits() {
				diff.differing += 1;
				diff.first.get_or_insert(index);
				diff.max = diff.max.max((e - a).abs());
			}
		}
		let common = expected.len().min(actual.len());
		for &e in &expected[common..] {
			signal += f64::from(e) * f64::from(e);
			noise += f64::from(e) * f64::from(e);
		}
		for &a in &actual[common..] {
			noise += f64::from(a) * f64::from(a);
		}
		if diff.differing > 0 && diff.first.is_none() {
			diff.first = Some(common);
		}
		diff.snr = if noise == 0.0 {
			f64::INFINITY
		} else {
			10.0 * (signal / noise).log10()
		};
		diff
	}

	/// Whether the two are bit for bit equal.
	pub fn exact(&self) -> bool {
		self.differing == 0
	}
}

impl fmt::Display for Diff {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self.first {
			None => f.write_str("exact"),
			Some(first) => write!(
				f,
				"{} samples differ from {first}, max {:.3e}, SNR {:.1} dB",
				self.differing, self.max, self.snr
			),
		}
	}
}
