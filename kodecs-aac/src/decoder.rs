use crate::AdtsConfig;
use crate::api::{self, Core, Error, Image, Replica, Room, Session};
use std::fmt;

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(match self {
			Self::Truncated => "truncated AAC input",
			Self::Invalid => "invalid AAC data or output dimensions",
			Self::Unsupported => "unsupported AAC tool or profile",
			Self::TooLong => "AAC input exceeds the format limit",
			Self::Changed => "AAC channel layout or rate changed",
		})
	}
}
impl std::error::Error for Error {}

/// The buffers behind both decoders, which differ in their framing. The core has all else.
struct CoreDecoder<const ADTS: bool> {
	config: api::Config,
	session: Box<Session>,
	cores: Vec<Core>,
	replicas: Vec<Replica>,
	images: Vec<Image>,
	rooms: Vec<Room>,
	spectra: Vec<f32>,
	samples: Vec<f32>,
}

impl<const ADTS: bool> CoreDecoder<ADTS> {
	fn open(config: api::Config) -> Self {
		let sizes = api::sizes(config, ADTS);
		let mut decoder = Self {
			config,
			session: bytemuck::zeroed_box(),
			cores: bytemuck::zeroed_vec(sizes.cores),
			replicas: bytemuck::zeroed_vec(sizes.replicas),
			images: bytemuck::zeroed_vec(sizes.images),
			rooms: bytemuck::zeroed_vec(sizes.rooms),
			spectra: bytemuck::zeroed_vec(sizes.spectra),
			samples: bytemuck::zeroed_vec(sizes.samples),
		};
		decoder.reset();
		decoder
	}

	fn reset(&mut self) {
		api::reset(&mut self.session, &mut self.cores, &mut self.replicas, &mut self.images);
	}

	fn config(&self) -> crate::Config {
		crate::Config::new(self.config)
	}

	fn frame_len(&self) -> usize {
		api::block_len(self.config)
	}

	fn decode_planar(&mut self, packet: &[u8], n: usize, planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		if planes.len() != usize::from(self.config.channels) || planes.iter().any(|p| p.len() < n) {
			return Err(Error::Invalid);
		}
		let samples = self.decode(packet)?;
		for (plane, samples) in planes.iter_mut().zip(samples.chunks_exact(n)) {
			plane[..n].copy_from_slice(samples);
		}
		Ok(n)
	}

	fn decode_interleaved(&mut self, packet: &[u8], n: usize, output: &mut [f32]) -> Result<usize, Error> {
		let channels = usize::from(self.config.channels);
		let output = output.get_mut(..channels * n).ok_or(Error::Invalid)?;
		api::weave(self.decode(packet)?, channels, output).map_err(|()| Error::Invalid)?;
		Ok(n)
	}

	/// The packet's samples, one channel after the other.
	fn decode(&mut self, packet: &[u8]) -> Result<&[f32], Error> {
		let n = api::decode(
			packet,
			ADTS,
			self.config,
			&mut self.session,
			&mut self.cores,
			&mut self.replicas,
			&mut self.images,
			&mut self.rooms,
			&mut self.spectra,
			&mut self.samples,
		)?;
		Ok(&self.samples[..n * usize::from(self.config.channels)])
	}
}

/// An AAC-LC and HE-AAC decoder for raw MPEG-4 access units.
///
/// Construction fixes the output shape from an AudioSpecificConfig. Each call consumes exactly
/// one raw access unit and writes one frame of samples per channel in [`Layout`](crate::Layout) order.
pub struct Decoder {
	inner: CoreDecoder<false>,
}

impl Decoder {
	/// RFC 6381 codec strings for AAC-LC, HE-AAC and HE-AAC v2.
	pub fn supports(codec: &str) -> bool {
		[
			"mp4a.40.2",
			"mp4a.40.02",
			"mp4a.67",
			"mp4a.40.5",
			"mp4a.40.05",
			"mp4a.40.29",
		]
		.iter()
		.any(|s| s.eq_ignore_ascii_case(codec))
	}

	/// Construct a raw-access-unit decoder from an MPEG-4 AudioSpecificConfig.
	pub fn new(asc: &[u8]) -> Result<Self, Error> {
		Ok(Self {
			inner: CoreDecoder::open(api::parse_config(asc)?),
		})
	}

	/// Rate, channels and signalling determined at construction.
	pub fn config(&self) -> crate::Config {
		self.inner.config()
	}

	/// Samples per output channel in one raw access unit.
	pub fn frame_len(&self) -> usize {
		self.inner.frame_len()
	}

	/// Forgets the audio so far, as for a new stream with the same configuration. Use it to seek, so that
	/// nothing from before is heard after. It allocates nothing.
	pub fn reset(&mut self) {
		self.inner.reset();
	}

	/// Write one raw access unit to one buffer per channel in [`Layout`](crate::Layout) order.
	pub fn decode_planar(&mut self, packet: &[u8], planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		let n = self.frame_len();
		self.inner.decode_planar(packet, n, planes)
	}

	/// Write one raw access unit as interleaved samples in [`Layout`](crate::Layout) order.
	pub fn decode_interleaved(&mut self, packet: &[u8], output: &mut [f32]) -> Result<usize, Error> {
		let n = self.frame_len();
		self.inner.decode_interleaved(packet, n, output)
	}
}

/// An AAC-LC or HE-AAC decoder for ADTS frames.
///
/// Parse the first frame with [`AdtsConfig::parse`], then pass the resulting configuration here.
/// The first frame remains available to the caller and must be passed to `decode_*` normally.
pub struct AdtsDecoder {
	inner: CoreDecoder<true>,
}

impl AdtsDecoder {
	/// Construct an ADTS decoder. The framing configuration was already inspected by
	/// [`AdtsConfig::parse`].
	pub fn new(config: AdtsConfig) -> Self {
		Self {
			inner: CoreDecoder::open(config.0),
		}
	}

	/// Rate, channels and signalling determined by the first ADTS frame.
	pub fn config(&self) -> crate::Config {
		self.inner.config()
	}

	/// Samples per output channel in one ADTS raw data block.
	pub fn frame_len(&self) -> usize {
		self.inner.frame_len()
	}

	/// Samples per output channel in an ADTS frame, which may contain one to four blocks.
	pub fn packet_len(&self, packet: &[u8]) -> Result<usize, Error> {
		Ok(usize::from(api::parse_adts(packet)?.blocks) * self.frame_len())
	}

	/// Forgets the audio so far, as for a new stream with the same configuration. Use it to seek, so that
	/// nothing from before is heard after. It allocates nothing.
	pub fn reset(&mut self) {
		self.inner.reset();
	}

	/// Decode one ADTS frame to one buffer per channel in [`Layout`](crate::Layout) order.
	pub fn decode_planar(&mut self, packet: &[u8], planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		let n = self.packet_len(packet)?;
		self.inner.decode_planar(packet, n, planes)
	}

	/// Decode one ADTS frame to interleaved samples in [`Layout`](crate::Layout) order.
	pub fn decode_interleaved(&mut self, packet: &[u8], output: &mut [f32]) -> Result<usize, Error> {
		let n = self.packet_len(packet)?;
		self.inner.decode_interleaved(packet, n, output)
	}
}
