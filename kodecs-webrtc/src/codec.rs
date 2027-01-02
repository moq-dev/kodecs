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
		let total = units.iter().try_fold(0usize, |total, unit| {
			if unit.is_empty() {
				return Err(Error::Payload);
			}
			total.checked_add(unit.len()).ok_or(Error::Limit)
		})?;
		api::packetize_validate(self.codec, units.len(), total, self.max_bytes.get())?;
		let agg_header = api::aggregate_header(self.codec);
		let mtu = self.mtu.get();
		let mut packets = Vec::new();
		let mut i = 0;
		while i < units.len() {
			let unit = units[i];
			// Greedily combine whole NALs only. A fragmented NAL always
			// occupies its own run of packets.
			if agg_header != 0 {
				let mut size = agg_header;
				let mut end = i;
				for n in &units[i..] {
					let Some(next) = api::aggregate_step(size, n.len(), mtu) else {
						break;
					};
					size = next;
					end += 1;
				}
				if end - i >= 2 {
					let mut payload = buffer(usize::from(mtu))?;
					let mut used = 0;
					for n in &units[i..end] {
						used = api::aggregate(&mut payload, used, self.codec == Codec::H265, n)?;
					}
					payload.truncate(used);
					push(
						&mut packets,
						CodecPacket {
							payload: payload.into(),
							marker: api::packet_marker(self.codec, end == units.len(), true, talkspurt),
							timestamp,
						},
					)?;
					i = end;
					continue;
				}
			}
			let mut offset = 0;
			while offset < unit.len() {
				let mut payload = buffer(api::fragment_capacity(mtu, unit.len()))?;
				let (next, size) = api::fragment(self.codec, unit, offset, &mut payload, predicted)?;
				payload.truncate(size);
				offset = next;
				let marker = api::packet_marker(self.codec, i + 1 == units.len(), offset == unit.len(), talkspurt);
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
	let mut state = api::Depacketizer::new(codec, initial.sequence, initial.timestamp, max_bytes.get());
	let mut result = Vec::new();
	let mut unit = Vec::new();
	for (i, p) in packets.iter().enumerate() {
		let last = i + 1 == packets.len();
		state.begin_packet(p.sequence, p.timestamp, p.marker, i == 0, last)?;
		while let Some(piece) = state.next_piece(p.data)? {
			if piece.start {
				unit.try_reserve(piece.len).map_err(|_| Error::Allocation)?;
				unit.extend_from_slice(&piece.prefix[..piece.len]);
			}
			let body = &p.data[piece.from..piece.end];
			unit.try_reserve(body.len()).map_err(|_| Error::Allocation)?;
			unit.extend_from_slice(body);
			if piece.finish {
				let mut done = std::mem::take(&mut unit);
				if let Some(trimmed) = api::trim_in_place(codec, &mut done)? {
					done.truncate(trimmed);
					push(&mut result, Bytes::from(done))?;
				}
			}
		}
	}
	state.finish()?;
	Ok(result)
}
