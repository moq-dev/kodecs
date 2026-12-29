use crate::api::{self, Error, High, Matrix, QmfScratch, SbrFrame, Scratch, Signal, Stereo};
use crate::{AdtsConfig, Layout};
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

#[derive(Clone, Copy)]
struct History {
	window: u8,
	overlap: [f32; 1024],
}

/// Shared decoder state. Public wrappers select raw or ADTS framing at construction.
struct CoreDecoder<const ADTS: bool> {
	config: api::Config,
	order: &'static [usize],
	seed: u32,
	history: Vec<History>,
	windows: Vec<u8>,
	spectra: Vec<f32>,
	pcm: Vec<f32>,
	scratch: Vec<Scratch>,
	fills: Vec<u32>,
	he: Option<Extension>,
}

impl<const ADTS: bool> CoreDecoder<ADTS> {
	fn open(config: api::Config) -> Self {
		let l = config.layout;
		let n = usize::from(l.front + l.side + l.back + l.lfe);
		let doubled = config.rate != config.core_rate;
		// number_of_raw_data_blocks_in_frame is two bits.
		let blocks = if ADTS { 4 } else { 1 };
		let slots = blocks * n;
		let channels = usize::from(config.channels);
		let order = match crate::Config::new(config).layout {
			Layout::Standard(layout) if n == channels => layout.wave_from_mpeg(),
			// PCE channels are already routed by tag. PS produces left then right.
			_ => &[0, 1, 2, 3, 4, 5, 6, 7][..channels],
		};
		debug_assert_eq!(order.len(), channels);
		Self {
			config,
			order,
			// Arbitrary. 4.6.13.3 leaves the noise sequence open.
			seed: 0x5a3c9e17,
			history: (0..n)
				.map(|_| History {
					window: 0,
					overlap: [0.0; 1024],
				})
				.collect(),
			windows: vec![0; slots],
			spectra: vec![0.0; slots * 1024],
			pcm: vec![0.0; blocks * channels * if doubled { 2048 } else { 1024 }],
			scratch: api::initial_scratch().to_vec(),
			fills: vec![0; slots],
			he: (!matches!(config.sbr, Signal::Absent)).then(|| Extension::new(n, channels)),
		}
	}

	fn config(&self) -> crate::Config {
		crate::Config::new(self.config)
	}

	fn frame_len(&self) -> usize {
		if self.config.rate != self.config.core_rate {
			2048
		} else {
			1024
		}
	}

	fn decode_planar(&mut self, packet: &[u8], n: usize, planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		let channels = usize::from(self.config.channels);
		if planes.len() != channels || planes.iter().any(|p| p.len() < n) {
			return Err(Error::Invalid);
		}
		self.render(packet, n)?;
		for (plane, &source) in planes.iter_mut().zip(self.order) {
			plane[..n].copy_from_slice(&self.pcm[source * n..(source + 1) * n]);
		}
		Ok(n)
	}

	fn decode_interleaved(&mut self, packet: &[u8], n: usize, output: &mut [f32]) -> Result<usize, Error> {
		let channels = usize::from(self.config.channels);
		let dst = output.get_mut(..channels * n).ok_or(Error::Invalid)?;
		self.render(packet, n)?;
		if channels == 1 {
			dst.copy_from_slice(&self.pcm[..n]);
		} else if channels == 2 && n == 1024 && self.history.len() == 2 {
			api::interleave(&self.pcm[..n], &self.pcm[n..2 * n], dst).map_err(|_| Error::Invalid)?;
		} else {
			for (dst_channel, &source) in self.order.iter().enumerate() {
				for (sample, value) in dst[dst_channel..]
					.iter_mut()
					.step_by(channels)
					.zip(&self.pcm[source * n..(source + 1) * n])
				{
					*sample = *value;
				}
			}
		}
		Ok(n)
	}

	fn render(&mut self, packet: &[u8], n: usize) -> Result<(), Error> {
		let step = self.frame_len();
		let channels = self.history.len();
		let slots = n / step * channels;
		let seed = api::packet(
			packet,
			&mut self.fills[..slots],
			ADTS,
			self.config,
			self.seed,
			&mut self.windows[..slots],
			&mut self.spectra[..slots * 1024],
		)?;
		// HE reconstruction is stateful and can reject a later payload.
		// Stage its filter state, including the core overlap, as one packet.
		if let Some(ext) = &mut self.he {
			ext.work.clone_from(&ext.saved);
			ext.work_high.clone_from(&ext.saved_high);
			ext.core.copy_from_slice(&self.history);
			if let Some(ps) = &mut ext.ps {
				ps.work.clone_from(&ps.saved);
			}
		}
		for block in 0..n / step {
			for (i, saved) in self.history.iter_mut().enumerate() {
				let h = match &mut self.he {
					Some(ext) => &mut ext.core[i],
					None => saved,
				};
				let slot = block * channels + i;
				let dst = &mut self.pcm[i * n + block * step..][..step];
				api::render(
					&self.spectra[slot * 1024..][..1024],
					h.window,
					self.windows[slot],
					&mut h.overlap,
					&mut dst[..1024],
					&mut self.scratch[0],
				)
				.map_err(|_| Error::Invalid)?;
				h.window = self.windows[slot];
				if let Some(ext) = &mut self.he {
					let span = self.fills[slot];
					let right = span == 1;
					let element = if right {
						i.checked_sub(1).ok_or(Error::Invalid)?
					} else {
						i
					};
					if !right {
						api::side_info(packet, span, self.config, &mut ext.work[i].frame)?;
					}
					let frame = ext.work[element].frame;
					let state = &mut ext.work[i];
					api::reconstruct(
						&frame,
						right,
						&dst[..1024],
						&mut ext.work_high[i],
						&mut ext.bands[0],
						&mut ext.scratch[0],
					)?;
					let stereo = if let Some(ps) = &mut ext.ps {
						api::stereo_bands(&frame, &mut ps.work[0], &mut ext.bands[0], &mut ps.right[0])?
					} else {
						false
					};
					api::synthesize_bands(&ext.bands[0], &mut state.joined, dst, &mut ext.scratch[0])?;
					if let Some(ps) = &mut ext.ps {
						let (left, right) = self.pcm.split_at_mut(n);
						let out = &mut right[block * step..][..step];
						if stereo {
							api::synthesize_bands(&ps.right[0], &mut ext.work[1].joined, out, &mut ext.scratch[0])?;
						} else {
							out.copy_from_slice(&left[block * step..][..step]);
							ext.work[1].joined = ext.work[0].joined;
						}
					}
				}
			}
		}
		if let Some(ext) = &mut self.he {
			std::mem::swap(&mut ext.saved, &mut ext.work);
			std::mem::swap(&mut ext.saved_high, &mut ext.work_high);
			std::mem::swap(&mut self.history, &mut ext.core);
			if let Some(ps) = &mut ext.ps {
				std::mem::swap(&mut ps.saved, &mut ps.work);
			}
		}
		self.seed = seed;
		Ok(())
	}
}

/// An AAC-LC and HE-AAC decoder for raw MPEG-4 access units.
///
/// Construction fixes the output shape from an AudioSpecificConfig. Each call consumes exactly
/// one raw access unit and writes one frame of samples per channel in [`Layout`] order.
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

	/// Write one raw access unit to one buffer per channel in [`Layout`] order.
	pub fn decode_planar(&mut self, packet: &[u8], planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		let n = self.frame_len();
		self.inner.decode_planar(packet, n, planes)
	}

	/// Write one raw access unit as interleaved samples in [`Layout`] order.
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

	/// Decode one ADTS frame to one buffer per channel in [`Layout`] order.
	pub fn decode_planar(&mut self, packet: &[u8], planes: &mut [&mut [f32]]) -> Result<usize, Error> {
		let n = self.packet_len(packet)?;
		self.inner.decode_planar(packet, n, planes)
	}

	/// Decode one ADTS frame to interleaved samples in [`Layout`] order.
	pub fn decode_interleaved(&mut self, packet: &[u8], output: &mut [f32]) -> Result<usize, Error> {
		let n = self.packet_len(packet)?;
		self.inner.decode_interleaved(packet, n, output)
	}
}

#[derive(Clone, Copy)]
struct State {
	frame: SbrFrame,
	joined: [f32; 1152],
}

struct Parametric {
	saved: Vec<Stereo>,
	work: Vec<Stereo>,
	right: Vec<Matrix>,
}

struct Extension {
	ps: Option<Parametric>,
	scratch: Vec<QmfScratch>,
	bands: Vec<Matrix>,
	saved: Vec<State>,
	work: Vec<State>,
	saved_high: Vec<High>,
	work_high: Vec<High>,
	core: Vec<History>,
}

impl Extension {
	fn new(n: usize, channels: usize) -> Self {
		let saved = vec![
			State {
				frame: SbrFrame::new(),
				joined: [0.0; 1152],
			};
			channels
		];
		Self {
			scratch: api::initial_qmf_scratch().to_vec(),
			bands: api::initial_matrices().to_vec(),
			ps: (n == 1 && channels == 2).then(|| Parametric {
				saved: api::initial_stereos().to_vec(),
				work: api::initial_stereos().to_vec(),
				right: api::initial_matrices().to_vec(),
			}),
			work: saved.clone(),
			saved_high: api::initial_highs().repeat(n),
			work_high: api::initial_highs().repeat(n),
			saved,
			core: vec![
				History {
					window: 0,
					overlap: [0.0; 1024]
				};
				n
			],
		}
	}
}
