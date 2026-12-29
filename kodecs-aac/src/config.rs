use crate::{Error, Signal, api};

/// The speaker group a channel belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Position {
	/// Front speakers, including the center.
	Front,
	/// Side speakers.
	Side,
	/// Back speakers, including the back center.
	Back,
	/// Low-frequency effects.
	Lfe,
}

/// How a channel is coded in the AAC core.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
	/// A single-channel or low-frequency effects element.
	Single(Position),
	/// One member of a channel pair, in left then right order.
	Pair(Position),
}

/// A numbered ISO channel configuration. Speakers are listed in WAVE output order.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeakerLayout {
	/// Front center.
	Mono = 1,
	/// Front left and right.
	Stereo = 2,
	/// Front left, right and center.
	Surround30 = 3,
	/// The 3.0 speakers followed by back center.
	Surround40 = 4,
	/// The 3.0 speakers followed by surround left and right.
	Surround50 = 5,
	/// The 3.0 speakers followed by LFE and surround left and right.
	Surround51 = 6,
	/// The 5.1 speakers followed by front left center and front right center.
	/// This follows ISO configuration 7, as in FFmpeg with `-strict strict`.
	Surround71Front = 7,
	/// The 5.1 speakers followed by back center.
	Surround61 = 11,
	/// The 3.0 speakers followed by LFE, back left and right, then side left and right.
	Surround71 = 12,
}

impl SpeakerLayout {
	/// Number of core channels, including LFE, before any parametric stereo expansion.
	pub const fn channels(self) -> usize {
		self.wave_from_mpeg().len()
	}

	fn from_configuration(number: u8) -> Self {
		match number {
			1 => Self::Mono,
			2 => Self::Stereo,
			3 => Self::Surround30,
			4 => Self::Surround40,
			5 => Self::Surround50,
			6 => Self::Surround51,
			7 => Self::Surround71Front,
			11 => Self::Surround61,
			12 => Self::Surround71,
			_ => unreachable!("numbered layouts validated by the AAC core"),
		}
	}

	// Each WAVE speaker's index in ISO/IEC 14496-3 table 1.19 element order.
	pub(crate) const fn wave_from_mpeg(self) -> &'static [usize] {
		match self {
			Self::Mono => &[0],
			Self::Stereo => &[0, 1],
			Self::Surround30 => &[1, 2, 0],
			Self::Surround40 => &[1, 2, 0, 3],
			Self::Surround50 => &[1, 2, 0, 3, 4],
			Self::Surround51 => &[1, 2, 0, 5, 3, 4],
			// The left/right center pair precedes the main front pair in the stream.
			Self::Surround71Front => &[3, 4, 0, 7, 5, 6, 1, 2],
			Self::Surround61 => &[1, 2, 0, 6, 3, 4, 5],
			Self::Surround71 => &[1, 2, 0, 7, 5, 6, 3, 4],
		}
	}
}

/// The channels declared by a program config element, in PCE program order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProgramLayout {
	channels: [Channel; 8],
	len: u8,
}

impl ProgramLayout {
	/// One entry per core channel. A pair contributes two consecutive entries.
	pub fn channels(&self) -> &[Channel] {
		&self.channels[..usize::from(self.len)]
	}
}

/// The decoder's channel layout. Numbered configurations use standard WAVE order,
/// while a program config element retains the order declared by the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Layout {
	/// A numbered ISO configuration with a standard speaker layout.
	Standard(SpeakerLayout),
	/// An explicit program config element, in its declared order.
	Program(ProgramLayout),
}

impl Layout {
	fn new(layout: api::Layout) -> Self {
		if layout.number != 0 {
			return Self::Standard(SpeakerLayout::from_configuration(layout.number));
		}

		use Position::{Back, Front, Lfe, Side};
		let mut channels = [Channel::Single(Front); 8];
		let mut len = 0;
		for (position, count) in [
			(Front, layout.front),
			(Side, layout.side),
			(Back, layout.back),
			(Lfe, layout.lfe),
		] {
			for _ in 0..count {
				// A PCE stores a CPE tag followed by a continuation byte.
				channels[len] = match layout.tags.to_le_bytes()[len] & 0xf0 {
					0x10 | 0x80 => Channel::Pair(position),
					_ => Channel::Single(position),
				};
				len += 1;
			}
		}
		Self::Program(ProgramLayout {
			channels,
			len: len as u8,
		})
	}
}

/// The decoder's fixed output format and the AAC core that supplies it.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Config {
	/// Sample rate of the AAC-LC core in Hz.
	pub core_rate: u32,
	/// Output sample rate in Hz, including SBR upsampling.
	pub rate: u32,
	/// Output channel count, including any stereo reconstructed from mono.
	pub channels: u8,
	/// Spectral band replication signalling.
	pub sbr: Signal,
	/// Parametric stereo signalling.
	pub ps: Signal,
	/// Core channels before parametric stereo expands a mono signal.
	pub layout: Layout,
}

impl Config {
	pub(crate) fn new(config: api::Config) -> Self {
		Self {
			core_rate: config.core_rate,
			rate: config.rate,
			channels: config.channels,
			sbr: config.sbr,
			ps: config.ps,
			layout: Layout::new(config.layout),
		}
	}
}

/// Read the output format from an MPEG-4 AudioSpecificConfig.
pub fn parse_config(asc: &[u8]) -> Result<Config, Error> {
	api::parse_config(asc).map(Config::new)
}

/// The channel configuration in an ADTS header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdtsChannelConfig {
	/// The first frame supplies a program config element.
	Program,
	/// A numbered ISO configuration from 1 through 7.
	Standard(SpeakerLayout),
}

/// The header of an AAC-LC ADTS frame.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Header {
	/// Sample rate of the core in Hz.
	pub core_rate: u32,
	/// Core layout signalling. See [`Config::channels`] for the output count.
	pub channel_config: AdtsChannelConfig,
	/// Bytes before the first block, including any header checksum.
	pub header_bytes: u8,
	/// Byte length of the entire frame, including this header.
	pub frame_bytes: u16,
	/// Number of raw data blocks in the frame, from one to four.
	pub blocks: u8,
}

impl Header {
	/// Resolve a numbered layout. A program config requires [`AdtsConfig::parse`].
	pub fn config(self) -> Result<Config, Error> {
		let AdtsChannelConfig::Standard(layout) = self.channel_config else {
			return Err(Error::Unsupported);
		};
		if layout as u8 > 7 {
			return Err(Error::Invalid);
		}
		api::Header {
			core_rate: self.core_rate,
			channels: layout as u8,
			header_bytes: self.header_bytes,
			frame_bytes: self.frame_bytes,
			blocks: self.blocks,
		}
		.config()
		.map(Config::new)
	}
}

/// Read an ADTS header from a prefix without requiring the rest of the frame.
pub fn parse_adts(data: &[u8]) -> Result<Header, Error> {
	let header = api::parse_adts(data)?;
	let channel_config = if header.channels == 0 {
		AdtsChannelConfig::Program
	} else {
		AdtsChannelConfig::Standard(SpeakerLayout::from_configuration(header.channels))
	};
	Ok(Header {
		core_rate: header.core_rate,
		channel_config,
		header_bytes: header.header_bytes,
		frame_bytes: header.frame_bytes,
		blocks: header.blocks,
	})
}

/// A validated ADTS stream configuration obtained without consuming its first frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AdtsConfig(pub(crate) api::Config);

impl AdtsConfig {
	/// Inspect the first ADTS frame. The input is borrowed and remains available for decoding.
	pub fn parse(first_frame: &[u8]) -> Result<Self, Error> {
		api::adts_config(first_frame).map(Self)
	}

	/// The output format fixed by the first frame.
	pub fn config(&self) -> Config {
		Config::new(self.0)
	}
}
