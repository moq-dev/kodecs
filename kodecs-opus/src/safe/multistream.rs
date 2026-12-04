//! Opus stream framing and channel layout, from libopus 1.6.1's multistream decoder.
//! Copyright (c) 2011 Xiph.Org Foundation and Gregory Maxwell.

use super::Error;
use super::celt;
use super::decoder::Stream;
use super::packet::{Packet, SampleRate};

/// How a multistream packet's Opus streams map to output channels (RFC 7845 §5.1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mapping {
	/// Opus streams in each packet.
	pub streams: u8,
	/// How many of those streams are stereo; they come first.
	pub coupled: u8,
	/// For each output channel, the decoded channel it takes: the left and right
	/// of each coupled stream, then each mono stream. 255 is silence.
	pub table: Vec<u8>,
}

impl Mapping {
	/// A mono or stereo stream (channel mapping family 0): one stream, coupled when stereo.
	pub fn family0(channels: u8) -> Result<Self, Error> {
		match channels {
			1 => Ok(Self {
				streams: 1,
				coupled: 0,
				table: vec![0],
			}),
			2 => Ok(Self {
				streams: 1,
				coupled: 1,
				table: vec![0, 1],
			}),
			_ => Err(Error::BadArg),
		}
	}
}

/// An Opus decoder for any channel mapping, mono and stereo included.
pub struct Decoder {
	rate: SampleRate,
	streams: Vec<Stream>,
	table: Vec<u8>,
	scratch: Vec<f32>,
}

impl Decoder {
	/// Decode `mapping` to its channels at `sample_rate`, which is 8, 12, 16, 24, or 48 kHz.
	pub fn new(sample_rate: u32, mapping: &Mapping) -> Result<Self, Error> {
		let rate = SampleRate::try_from(sample_rate)?;
		let streams = usize::from(mapping.streams);
		let coupled = usize::from(mapping.coupled);
		let decoded_channels = streams + coupled;
		if !(1..=255).contains(&mapping.table.len())
			|| streams == 0
			|| coupled > streams
			|| decoded_channels > 255
			|| mapping
				.table
				.iter()
				.any(|&channel| channel != 255 && usize::from(channel) >= decoded_channels)
		{
			return Err(Error::BadArg);
		}
		let mut decoders = Vec::new();
		decoders.try_reserve_exact(streams).map_err(|_| Error::AllocFail)?;
		for index in 0..streams {
			decoders.push(Stream::new(rate, if index < coupled { 2 } else { 1 })?);
		}
		Ok(Self {
			rate,
			streams: decoders,
			table: mapping.table.clone(),
			scratch: Vec::new(),
		})
	}

	/// Scale the output by `gain` in Q7.8 dB (1/256 dB), as an OpusHead's output gain is.
	/// Resets keep it.
	pub fn set_gain(&mut self, gain: i16) -> Result<(), Error> {
		let scale = if gain == 0 {
			1.0
		} else {
			celt::exp2(6.488_141e-4 * f32::from(gain))
		};
		for stream in &mut self.streams {
			stream.gain = scale;
		}
		Ok(())
	}

	/// Decode `packet` into interleaved `pcm`, returning the samples per channel written.
	///
	/// An empty `packet` was lost: the decoder conceals as many samples per channel
	/// as `pcm` holds, a multiple of 2.5 ms, but at most 120 ms per call, so a longer
	/// gap takes several calls, each advancing by the count returned. Otherwise
	/// `pcm` must hold the whole packet, up to 120 ms.
	pub fn decode_float(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		let channels = self.table.len();
		let capacity = pcm.len() / channels;
		i32::try_from(packet.len()).map_err(|_| Error::BadArg)?;
		i32::try_from(capacity).map_err(|_| Error::BadArg)?;
		let rate = self.rate as usize;
		let capacity = capacity.min(rate * 3 / 25);
		if capacity == 0 {
			return Err(Error::BadArg);
		}

		if packet.is_empty() {
			if !capacity.is_multiple_of(rate / 400) {
				return Err(Error::BadArg);
			}
			return self.decode_streams(std::iter::repeat_n(None, self.streams.len()), capacity, pcm);
		}
		if self.streams.len() == 1 {
			let parsed = Packet::parse(packet)?;
			let samples = parsed.samples(self.rate);
			if samples > capacity {
				return Err(Error::BufferTooSmall);
			}
			return self.decode_streams(std::iter::once(Some(&parsed)), samples, pcm);
		}

		// Validate every elementary packet and their common duration before decoding any.
		let mut rest = packet;
		let mut packets = Vec::new();
		packets
			.try_reserve_exact(self.streams.len())
			.map_err(|_| Error::AllocFail)?;
		let mut samples = 0;
		for index in 0..self.streams.len() {
			let parsed = if index + 1 == self.streams.len() {
				Packet::parse(rest)?
			} else {
				Packet::parse_self_delimited(rest)?
			};
			let duration = parsed.samples(self.rate);
			if index != 0 && duration != samples {
				return Err(Error::InvalidPacket);
			}
			samples = duration;
			rest = &rest[parsed.packet_bytes()..];
			packets.push(parsed);
		}
		if samples > capacity {
			return Err(Error::BufferTooSmall);
		}
		self.decode_streams(packets.iter().map(Some), samples, pcm)
	}

	fn decode_streams<'a>(
		&mut self,
		packets: impl Iterator<Item = Option<&'a Packet<'a>>>,
		samples: usize,
		pcm: &mut [f32],
	) -> Result<usize, Error> {
		let channels = self.table.len();
		let pcm = &mut pcm[..samples * channels];
		let mut first = 0;
		for (stream, packet) in self.streams.iter_mut().zip(packets) {
			let end = first + stream.channels;
			let needed = samples * stream.channels;
			if self.scratch.len() < needed {
				self.scratch
					.try_reserve_exact(needed - self.scratch.len())
					.map_err(|_| Error::AllocFail)?;
				self.scratch.resize(needed, 0.0);
			}
			let scratch = &mut self.scratch[..needed];
			stream.decode(packet, scratch, false)?;
			for (channel, &source) in self.table.iter().enumerate() {
				let source = usize::from(source);
				if (first..end).contains(&source) {
					let source = source - first;
					for (out, input) in pcm
						.chunks_exact_mut(channels)
						.zip(scratch.chunks_exact(stream.channels))
					{
						out[channel] = input[source];
					}
				}
			}
			first = end;
		}
		for (channel, &source) in self.table.iter().enumerate() {
			if source == 255 {
				for out in pcm.chunks_exact_mut(channels) {
					out[channel] = 0.0;
				}
			}
		}
		Ok(samples)
	}

	/// Forget all history, as if newly created, keeping the gain.
	pub fn reset(&mut self) -> Result<(), Error> {
		for stream in &mut self.streams {
			stream.reset();
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{Application, Encoder};

	#[test]
	fn silk_mono_decode_conceal_and_reset() {
		// A 20 ms wideband SILK frame from the C libopus encoder.
		static PACKET: &[u8] = &[
			72, 130, 137, 99, 64, 152, 114, 161, 60, 60, 9, 112, 206, 59, 63, 82, 50, 234, 40, 218, 38, 84, 5, 50, 230,
			12, 61, 191, 3, 68, 17, 115, 5, 202, 132, 49, 43, 44, 25, 229, 192,
		];

		for sample_rate in [48_000, 24_000] {
			let mut decoder = Decoder::new(sample_rate, &Mapping::family0(1).unwrap()).unwrap();
			let samples = sample_rate as usize / 50;
			let mut decoded = vec![0.0; samples];
			assert_eq!(decoder.decode_float(PACKET, &mut decoded).unwrap(), samples);
			assert!(decoded.iter().any(|&sample| sample != 0.0));

			let mut pcm = vec![0.0; samples];
			assert_eq!(decoder.decode_float(&[], &mut pcm).unwrap(), samples);
			assert!(pcm.iter().any(|&sample| sample != 0.0));

			decoder.reset().unwrap();
			assert_eq!(decoder.decode_float(PACKET, &mut pcm).unwrap(), samples);
			assert_eq!(pcm, decoded);
		}
	}

	#[test]
	fn decodes_and_conceals_each_mode() {
		// 20 ms stereo SILK, 20 ms mono hybrid, and 10 ms mono CELT frames from the C libopus encoder.
		static STEREO_SILK: &[u8] = &[
			76, 172, 197, 113, 106, 128, 162, 166, 69, 211, 57, 158, 17, 221, 38, 6, 173, 20, 70, 36, 221, 51, 116, 54,
			40, 48, 98, 251, 114, 200, 24, 143, 42, 84, 145, 204, 188, 3, 59, 33, 201, 137, 174, 132, 218, 93, 65, 210,
			108, 151, 112, 0, 76, 239, 227, 187, 3, 168, 214, 194, 124, 58, 70, 199, 117, 88, 28, 137, 153, 42, 26,
			215, 2, 190, 103, 128, 117, 241, 43, 105, 178, 142, 177, 23, 117, 32, 244, 169, 234, 194, 233, 229, 138,
			78, 192,
		];
		static MONO_HYBRID: &[u8] = &[
			120, 131, 16, 173, 86, 163, 225, 216, 0, 0, 4, 237, 175, 10, 104, 112, 215, 146, 232, 112, 83, 225, 147,
			231, 37, 62, 165, 117, 112, 128, 241, 43, 193, 240, 173, 32, 54, 35, 143, 103, 242, 97, 104, 158, 180, 107,
			228, 110, 11, 157, 117, 105, 247, 196, 95, 238, 195, 228, 225, 86, 117, 20, 31, 212, 109, 5, 34, 255, 184,
			117, 162, 192, 122, 177, 56, 91, 244, 91, 7, 34, 113, 101, 231, 242, 244, 128, 216, 245, 140, 74,
		];
		static MONO_CELT: &[u8] = &[
			240, 181, 69, 176, 73, 111, 52, 66, 237, 168, 153, 143, 96, 246, 243, 247, 111, 211, 19, 4, 62, 168, 203,
			130, 92, 158, 107, 114, 169, 5, 213, 194, 112, 57, 185, 44,
		];

		for (packet, channels, samples) in [(STEREO_SILK, 2, 960), (MONO_HYBRID, 1, 960), (MONO_CELT, 1, 480)] {
			let mut decoder = Decoder::new(48_000, &Mapping::family0(channels).unwrap()).unwrap();
			let mut pcm = vec![0.0; samples * usize::from(channels)];
			assert_eq!(decoder.decode_float(packet, &mut pcm).unwrap(), samples);
			assert!(pcm.iter().any(|&sample| sample != 0.0));
			assert_eq!(decoder.decode_float(&[], &mut pcm).unwrap(), samples);
		}
	}

	#[test]
	fn stereo_round_trips() {
		let mut encoder = Encoder::new(48_000, 2, Application::Audio).unwrap();
		let mut decoder = Decoder::new(48_000, &Mapping::family0(2).unwrap()).unwrap();
		decoder.set_gain(-256).unwrap();

		let mut packet = [0u8; 4000];
		let len = encoder.encode_float(&[0.0; 960 * 2], &mut packet).unwrap();
		let mut pcm = [0.0f32; 5760 * 2];
		assert_eq!(decoder.decode_float(&packet[..len], &mut pcm).unwrap(), 960);

		// A loss conceals as much as `pcm` holds, up to 120 ms.
		assert_eq!(decoder.decode_float(&[], &mut pcm[..480 * 2]).unwrap(), 480);
		let mut long = [0.0f32; 9600 * 2];
		assert_eq!(decoder.decode_float(&[], &mut long).unwrap(), 5760);
		decoder.reset().unwrap();
	}

	#[test]
	fn rejects_bad_arguments() {
		assert_eq!(Mapping::family0(3).err(), Some(Error::BadArg));
		// More coupled streams than streams.
		let mapping = Mapping {
			streams: 1,
			coupled: 2,
			table: vec![0, 1],
		};
		assert_eq!(Decoder::new(48_000, &mapping).err(), Some(Error::BadArg));

		let mut decoder = Decoder::new(48_000, &Mapping::family0(2).unwrap()).unwrap();
		assert_eq!(
			decoder.decode_float(&[0xff; 3], &mut [0.0; 5760 * 2]),
			Err(Error::InvalidPacket)
		);
	}
}
