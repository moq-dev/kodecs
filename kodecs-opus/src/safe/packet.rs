//! Opus packet framing, including the self-delimited form used by multistream.
//! Copyright (c) 2011 Xiph.Org Foundation and Skype Limited, 2024 Arm Limited.

pub(super) use super::config::{Bandwidth, Mode, SampleRate};
use super::Error;

/// Samples per channel in each of `packet`'s frames at `sample_rate`, read from its
/// TOC byte, or `None` for an empty packet or a rate Opus does not code (8, 12, 16,
/// 24, or 48 kHz).
pub fn samples_per_frame(packet: &[u8], sample_rate: u32) -> Option<usize> {
	let rate = SampleRate::try_from(sample_rate).ok()?;
	Some(Toc::new(*packet.first()?).samples_per_frame(rate))
}

/// The coded size in bytes of each of `packet`'s frames, its padding parsed off.
pub fn frame_sizes(packet: &[u8]) -> Result<Vec<usize>, Error> {
	i32::try_from(packet.len()).map_err(|_| Error::InvalidPacket)?;
	Ok(Packet::parse(packet)?.frames().map(<[u8]>::len).collect())
}

/// RFC 6716 limits a packet to 120 ms, or 48 frames of 2.5 ms.
const MAX_FRAMES: usize = 48;
const MAX_PACKET_SAMPLES_48K: usize = 5760;
const MAX_FRAME_BYTES: usize = 1275;

/// The table-of-contents byte that opens each elementary Opus stream packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Toc(u8);

impl Toc {
	/// Interpret a raw TOC byte.
	pub(super) const fn new(byte: u8) -> Self {
		Self(byte)
	}

	/// The frame's coding mode.
	pub(super) const fn mode(self) -> Mode {
		match self.0 >> 3 {
			0..=11 => Mode::Silk,
			12..=15 => Mode::Hybrid,
			_ => Mode::Celt,
		}
	}

	/// The frame's coded audio bandwidth.
	pub(super) const fn bandwidth(self) -> Bandwidth {
		match self.0 >> 3 {
			0..=3 | 16..=19 => Bandwidth::Narrow,
			4..=7 => Bandwidth::Medium,
			8..=11 | 20..=23 => Bandwidth::Wide,
			12..=13 | 24..=27 => Bandwidth::SuperWide,
			_ => Bandwidth::Full,
		}
	}

	/// The frame's coded channel count.
	pub(super) const fn channels(self) -> usize {
		1 + ((self.0 >> 2) & 1) as usize
	}

	/// The samples per channel in a frame at the chosen output rate.
	pub(super) const fn samples_per_frame(self, rate: SampleRate) -> usize {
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

/// An elementary packet with validated framing and borrowed payload.
#[derive(Debug)]
pub(super) struct Packet<'a> {
	toc: Toc,
	packet_bytes: usize,
	payload: &'a [u8],
	sizes: [u16; MAX_FRAMES],
	count: usize,
}

impl<'a> Packet<'a> {
	/// Parse a packet whose end is given by the end of the input.
	pub(super) fn parse(data: &'a [u8]) -> Result<Self, Error> {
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
		Ok(Self {
			toc,
			packet_bytes: payload_offset + payload_bytes + padding,
			payload,
			sizes,
			count,
		})
	}

	/// The packet's TOC.
	pub(super) const fn toc(&self) -> Toc {
		self.toc
	}

	/// Total samples per channel in the packet at the chosen output rate.
	pub(super) const fn samples(&self, rate: SampleRate) -> usize {
		self.count * self.toc.samples_per_frame(rate)
	}

	/// The bytes consumed by this elementary packet in a multistream packet.
	pub(super) const fn packet_bytes(&self) -> usize {
		self.packet_bytes
	}

	/// The encoded frames in wire order, which can include empty frames.
	pub(super) fn frames(&self) -> impl ExactSizeIterator<Item = &'a [u8]> + '_ {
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
		for (packet, start, sizes) in [
			(&[0, 2, 11, 12][..], 2, &[2][..]),
			(&[1, 1, 11, 12], 2, &[1, 1]),
			(&[2, 0, 1, 12], 3, &[0, 1]),
			(&[3, 0x42, 2, 1, 11, 12, 21, 22], 4, &[1, 1]),
			(&[3, 0xc2, 2, 1, 0, 11, 21, 22], 5, &[1, 0]),
		] {
			let next = [0xf8, 99];
			let data = [packet, &next].concat();
			let parsed = Packet::parse_self_delimited(&data).unwrap();
			assert_eq!(parsed.payload.as_ptr(), data[start..].as_ptr());
			assert_eq!(parsed.frames().map(<[u8]>::len).collect::<Vec<_>>(), sizes);
			assert_eq!(&data[parsed.packet_bytes()..], next);
			assert!(Packet::parse_self_delimited(&packet[..packet.len() - 1]).is_err());
		}
	}

	#[test]
	fn reads_the_toc() {
		// Config 31 (CELT FB 20 ms), one frame of three bytes.
		let packet = [31 << 3, 1, 2, 3];
		assert_eq!(samples_per_frame(&packet, 48_000), Some(960));
		assert_eq!(samples_per_frame(&[], 48_000), None);
		assert_eq!(samples_per_frame(&packet, 44_100), None);
		assert_eq!(frame_sizes(&packet), Ok(vec![3]));
	}

	#[test]
	fn rejects_a_malformed_packet() {
		assert_eq!(frame_sizes(&[]), Err(Error::InvalidPacket));
		// Code 3 with a frame count of 63, above the 48 a packet holds.
		assert_eq!(frame_sizes(&[0x03, 63]), Err(Error::InvalidPacket));
	}
}
