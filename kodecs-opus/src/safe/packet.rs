//! Opus packet framing, including the self-delimited form used by multistream.
//! Copyright (c) 2011 Xiph.Org Foundation and Skype Limited, 2024 Arm Limited.

pub use super::config::{Bandwidth, Mode, SampleRate};
use super::Error;

/// RFC 6716 limits a packet to 120 ms, or 48 frames of 2.5 ms.
const MAX_FRAMES: usize = 48;
const MAX_PACKET_SAMPLES_48K: usize = 5760;
const MAX_FRAME_BYTES: usize = 1275;

/// The table-of-contents byte that opens each elementary Opus stream packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Toc(u8);

impl Toc {
	/// Interpret a raw TOC byte.
	pub const fn new(byte: u8) -> Self {
		Self(byte)
	}

	/// The unmodified TOC byte.
	pub const fn byte(self) -> u8 {
		self.0
	}

	/// The frame's coding mode.
	pub const fn mode(self) -> Mode {
		match self.0 >> 3 {
			0..=11 => Mode::Silk,
			12..=15 => Mode::Hybrid,
			_ => Mode::Celt,
		}
	}

	/// The frame's coded audio bandwidth.
	pub const fn bandwidth(self) -> Bandwidth {
		match self.0 >> 3 {
			0..=3 | 16..=19 => Bandwidth::Narrow,
			4..=7 => Bandwidth::Medium,
			8..=11 | 20..=23 => Bandwidth::Wide,
			12..=13 | 24..=27 => Bandwidth::SuperWide,
			_ => Bandwidth::Full,
		}
	}

	/// The frame's coded channel count.
	pub const fn channels(self) -> usize {
		1 + ((self.0 >> 2) & 1) as usize
	}

	/// The samples per channel in a frame at the chosen output rate.
	pub const fn samples_per_frame(self, rate: SampleRate) -> usize {
		let rate = rate as usize;
		let duration_code = (self.0 >> 3) & 3;
		match self.mode() {
			Mode::Celt => (rate << duration_code) / 400,
			Mode::Hybrid => (rate << (duration_code & 1)) / 100,
			Mode::Silk if duration_code == 3 => rate * 60 / 1000,
			Mode::Silk => (rate << duration_code) / 100,
		}
	}
}

/// Read the declared frame count from the header alone, as libopus's TOC helper does.
pub fn frame_count(data: &[u8]) -> Result<usize, Error> {
	let (&toc, rest) = data.split_first().ok_or(Error::BadArg)?;
	match toc & 3 {
		0 => Ok(1),
		1 | 2 => Ok(2),
		_ => Ok(usize::from(rest.first().ok_or(Error::InvalidPacket)? & 0x3f)),
	}
}

/// An elementary packet with validated framing and borrowed payload and padding.
#[derive(Debug)]
pub struct Packet<'a> {
	toc: Toc,
	payload_offset: usize,
	payload: &'a [u8],
	padding: &'a [u8],
	sizes: [u16; MAX_FRAMES],
	count: usize,
}

impl<'a> Packet<'a> {
	/// Parse a packet whose end is given by the end of the input.
	pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
		Self::parse_inner(data, false)
	}

	/// Parse one self-delimited packet at the start of a multistream packet.
	pub(crate) fn parse_self_delimited(data: &'a [u8]) -> Result<Self, Error> {
		Self::parse_inner(data, true)
	}

	fn parse_inner(data: &'a [u8], self_delimited: bool) -> Result<Self, Error> {
		let (&byte, mut rest) = data.split_first().ok_or(Error::InvalidPacket)?;
		let toc = Toc::new(byte);
		let mut padding = 0;
		let (count, cbr) = match byte & 3 {
			0 => (1, true),
			1 => (2, true),
			2 => (2, false),
			_ => {
				let header = take_byte(&mut rest)?;
				let count = usize::from(header & 0x3f);
				let samples = toc.samples_per_frame(SampleRate::Hz48000);
				if count == 0 || count * samples > MAX_PACKET_SAMPLES_48K {
					return Err(Error::InvalidPacket);
				}
				if header & 0x40 != 0 {
					loop {
						let byte = take_byte(&mut rest)?;
						// Reserve padding in the length budget without advancing the payload cursor.
						let bytes = usize::from(if byte == 255 { 254 } else { byte });
						let len = rest.len().checked_sub(bytes).ok_or(Error::InvalidPacket)?;
						rest = &rest[..len];
						padding += bytes;
						if byte != 255 {
							break;
						}
					}
				}
				(count, header & 0x80 == 0)
			}
		};

		let mut sizes = [0; MAX_FRAMES];
		let mut known_bytes = 0;
		if !cbr {
			for size in &mut sizes[..count - 1] {
				*size = read_size(&mut rest)?;
				known_bytes += usize::from(*size);
				if known_bytes > rest.len() {
					return Err(Error::InvalidPacket);
				}
			}
		}

		let last = if self_delimited {
			usize::from(read_size(&mut rest)?)
		} else if cbr {
			if !rest.len().is_multiple_of(count) {
				return Err(Error::InvalidPacket);
			}
			rest.len() / count
		} else {
			rest.len() - known_bytes
		};
		if last > MAX_FRAME_BYTES {
			return Err(Error::InvalidPacket);
		}
		let payload_bytes = if cbr {
			sizes[..count].fill(last as u16);
			count * last
		} else {
			sizes[count - 1] = last as u16;
			known_bytes + last
		};
		let payload = rest.get(..payload_bytes).ok_or(Error::InvalidPacket)?;
		let payload_offset = data.len() - rest.len() - padding;
		let end = payload_offset + payload_bytes;
		Ok(Self {
			toc,
			payload_offset,
			payload,
			padding: &data[end..end + padding],
			sizes,
			count,
		})
	}

	/// The packet's TOC.
	pub const fn toc(&self) -> Toc {
		self.toc
	}

	/// The byte offset where the first frame begins.
	pub const fn payload_offset(&self) -> usize {
		self.payload_offset
	}

	/// The bytes consumed by this elementary packet in a multistream packet.
	pub(crate) const fn packet_bytes(&self) -> usize {
		self.payload_offset + self.payload.len() + self.padding.len()
	}

	/// The padding after the frames, including any extension bytes it carries.
	pub const fn padding(&self) -> &'a [u8] {
		self.padding
	}

	/// The encoded frames in wire order, which can include empty frames.
	pub fn frames(&self) -> impl ExactSizeIterator<Item = &'a [u8]> + '_ {
		let mut payload = self.payload;
		self.sizes[..self.count].iter().map(move |&size| {
			let (frame, rest) = payload.split_at(usize::from(size));
			payload = rest;
			frame
		})
	}
}

fn take_byte(data: &mut &[u8]) -> Result<u8, Error> {
	let (&byte, rest) = data.split_first().ok_or(Error::InvalidPacket)?;
	*data = rest;
	Ok(byte)
}

fn read_size(data: &mut &[u8]) -> Result<u16, Error> {
	let first = u16::from(take_byte(data)?);
	if first < 252 {
		return Ok(first);
	}
	Ok(first + 4 * u16::from(take_byte(data)?))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn self_delimited_streams_leave_the_next_toc_unread() {
		for (packet, start, sizes, padding) in [
			(&[0, 2, 11, 12][..], 2, &[2][..], &[][..]),
			(&[1, 1, 11, 12], 2, &[1, 1], &[]),
			(&[2, 0, 1, 12], 3, &[0, 1], &[]),
			(&[3, 0x42, 2, 1, 11, 12, 21, 22], 4, &[1, 1], &[21, 22]),
			(&[3, 0xc2, 2, 1, 0, 11, 21, 22], 5, &[1, 0], &[21, 22]),
		] {
			let next = [0xf8, 99];
			let data = [packet, &next].concat();
			let parsed = Packet::parse_self_delimited(&data).unwrap();
			assert_eq!(parsed.payload_offset(), start);
			assert_eq!(parsed.frames().map(<[u8]>::len).collect::<Vec<_>>(), sizes);
			assert_eq!(parsed.padding(), padding);
			assert_eq!(&data[parsed.packet_bytes()..], next);
			assert!(Packet::parse_self_delimited(&packet[..packet.len() - 1]).is_err());
		}
	}
}
