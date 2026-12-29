//! Unit boundaries stay explicit, including inside H.26x and AV1 aggregates.
use crate::{Error, api, rtp::push};
pub use api::Codec;
use bytes::Bytes;
use std::num::{NonZeroU16, NonZeroUsize};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodecPacket {
	pub payload: Bytes,
	pub marker: bool,
	pub timestamp: u32,
}

/// RTP payload budget excludes RTP, RTX, transport and security overhead.
#[derive(Clone, Copy, Debug)]
pub struct Packetizer {
	codec: Codec,
	mtu: NonZeroU16,
	max_bytes: NonZeroUsize,
}

fn buffer(size: usize) -> Result<Vec<u8>, Error> {
	let mut out = Vec::new();
	out.try_reserve_exact(size).map_err(|_| Error::Allocation)?;
	out.resize(size, 0);
	Ok(out)
}

impl Packetizer {
	pub fn new(codec: Codec, mtu: NonZeroU16, max_bytes: NonZeroUsize) -> Self {
		Self { codec, mtu, max_bytes }
	}

	/// Supply raw NALs (no Annex B), AV1 RTP-form OBUs (no size field),
	/// or one complete VP8/VP9 frame or Opus packet. VP9 uses predicted
	/// for its P bit. Opus sets M only for the beginning of a talkspurt.
	pub fn packetize(
		&self,
		units: &[&[u8]],
		timestamp: u32,
		predicted: bool,
		talkspurt: bool,
	) -> Result<Vec<CodecPacket>, Error> {
		let nal = matches!(self.codec, Codec::H264 | Codec::H265);
		if units.is_empty() || (!nal && self.codec != Codec::Av1 && units.len() != 1) {
			return Err(Error::Payload);
		}
		let mut remaining = self.max_bytes.get();
		for unit in units {
			if unit.is_empty() {
				return Err(Error::Payload);
			}
			remaining = remaining.checked_sub(unit.len()).ok_or(Error::Limit)?;
		}
		let mtu = usize::from(self.mtu.get());
		let mut packets = Vec::new();
		let mut i = 0;
		while i < units.len() {
			let unit = units[i];
			// Greedily combine whole NALs only. A fragmented NAL always
			// occupies its own run of packets.
			if nal {
				let mut size = if self.codec == Codec::H265 { 2usize } else { 1 };
				let mut end = i;
				for n in &units[i..] {
					size = size.saturating_add(2).saturating_add(n.len());
					if size > mtu {
						break;
					}
					end += 1;
				}
				if end - i >= 2 {
					let mut payload = buffer(mtu)?;
					let mut used = 0;
					for n in &units[i..end] {
						used = api::aggregate(&mut payload, used, self.codec == Codec::H265, n)?;
					}
					payload.truncate(used);
					push(
						&mut packets,
						CodecPacket {
							payload: payload.into(),
							marker: end == units.len(),
							timestamp,
						},
					)?;
					i = end;
					continue;
				}
			}
			let mut offset = 0;
			while offset < unit.len() {
				let mut payload = buffer(mtu.min(unit.len().saturating_add(3)))?;
				let (next, size) = api::fragment(self.codec, unit, offset, &mut payload, predicted)?;
				payload.truncate(size);
				offset = next;
				let marker = if self.codec == Codec::Opus {
					talkspurt
				} else {
					i + 1 == units.len() && offset == unit.len()
				};
				push(
					&mut packets,
					CodecPacket {
						payload: payload.into(),
						marker,
						timestamp,
					},
				)?;
			}
			i += 1;
		}
		Ok(packets)
	}
}

/// Borrowed packets in transmission order from a single RTP source.
#[derive(Clone, Copy, Debug)]
pub struct Payload<'a> {
	pub sequence: u16,
	pub timestamp: u32,
	pub marker: bool,
	pub data: &'a [u8],
}

/// Reassemble one frame atomically. Feed a complete ordered frame, including
/// the final marker (except for Opus). A missing FU causes the whole call to fail.
///
/// Returns NALs, AV1 OBUs without size fields, one VP9 frame per spatial layer, or
/// the whole VP8 frame or Opus packet. Drops AV1 temporal delimiters and tile lists.
pub fn depacketize(codec: Codec, packets: &[Payload<'_>], max_bytes: NonZeroUsize) -> Result<Vec<Bytes>, Error> {
	let initial = packets.first().ok_or(Error::Payload)?;
	let mut expected = initial.sequence;
	let mut remaining = max_bytes.get();
	let mut result = Vec::new();
	let mut unit = Vec::new();
	let mut active = None;
	for (i, p) in packets.iter().enumerate() {
		let last = i + 1 == packets.len();
		if p.timestamp != initial.timestamp || p.sequence != expected || (codec != Codec::Opus && p.marker != last) {
			return Err(Error::Sequence);
		}
		expected = api::next_sequence(expected);
		let mut offset = 0;
		let mut ordinal = 0;
		loop {
			let piece = api::unpack(codec, p.data, offset, ordinal, i == 0, last)?;
			if piece.start {
				if active.is_some() {
					return Err(Error::Sequence);
				}
				active = Some(piece.prefix);
				remaining = remaining.checked_sub(piece.len).ok_or(Error::Limit)?;
				unit.try_reserve(piece.len).map_err(|_| Error::Allocation)?;
				unit.extend_from_slice(&piece.prefix[..piece.len]);
			} else if active != Some(piece.prefix) {
				return Err(Error::Sequence);
			}
			let body = &p.data[piece.from..piece.end];
			remaining = remaining.checked_sub(body.len()).ok_or(Error::Limit)?;
			unit.try_reserve(body.len()).map_err(|_| Error::Allocation)?;
			unit.extend_from_slice(body);
			if piece.finish {
				let mut done = std::mem::take(&mut unit);
				if let Some((header, body)) = api::trim(codec, &done)? {
					if body > header {
						done.drain(header..body);
						done[0] &= !2; // obu_has_size_field
					}
					push(&mut result, Bytes::from(done))?;
				}
				active = None;
			}
			if piece.end == p.data.len() {
				break;
			}
			ordinal += 1;
			offset = piece.end;
		}
	}
	if active.is_some() {
		return Err(Error::Sequence);
	}
	Ok(result)
}
