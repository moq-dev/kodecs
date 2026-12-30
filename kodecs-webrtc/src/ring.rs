//! One immutable packet per slot. A viewer owns only the mapping from
//! extended packet numbers to its independent RTP and RTX sequence spaces.
use crate::{CodecPacket, Error, Extension, Nack, api, rtp::write_prefix};
pub use api::Stream;
use std::{num::NonZeroU16, sync::Arc};

#[derive(Debug)]
pub struct SharedRing {
	slots: Vec<Option<CodecPacket>>,
	capacity: u16,
	next: u64,
	identity: Arc<()>,
}

/// A single logical datagram. Send the header, then the two OSN bytes when present
/// (RTX only), then the payload, or clone the Bytes handle before overwriting the history.
#[derive(Debug)]
pub struct Transmission<'a, 'b> {
	pub header: &'a [u8],
	pub payload: &'b bytes::Bytes,
	pub osn: Option<[u8; 2]>,
}

#[derive(Debug)]
pub struct ViewerCursor {
	identity: Arc<()>,
	media: Stream,
	rtx: Stream,
	next: u64,
	first: u64,
	offset: u16,
	time_offset: u32,
}

impl SharedRing {
	pub fn capacity(&self) -> usize {
		self.capacity as usize
	}
	pub fn len(&self) -> usize {
		self.slots.iter().filter(|slot| slot.is_some()).count()
	}
	pub fn is_empty(&self) -> bool {
		self.next == 0
	}
	/// At most one half-cycle of 16-bit sequence numbers can be retained.
	pub fn new(capacity: NonZeroU16) -> Result<Self, Error> {
		let capacity = capacity.get();
		api::slot(0, capacity)?;
		let mut slots = Vec::new();
		slots
			.try_reserve_exact(capacity as usize)
			.map_err(|_| Error::Allocation)?;
		slots.resize_with(capacity as usize, || None);
		Ok(Self {
			capacity,
			slots,
			next: 0,
			identity: Arc::new(()),
		})
	}

	pub fn push(&mut self, packet: CodecPacket) -> Result<(), Error> {
		if packet.payload.is_empty() || packet.payload.len() > 65535 - 14 {
			return Err(Error::Limit);
		}
		let next = api::advance(self.next)?;
		self.slots[api::slot(self.next, self.capacity)?] = Some(packet);
		self.next = next;
		Ok(())
	}

	fn get(&self, index: u64) -> Result<&CodecPacket, Error> {
		if index < api::oldest(self.next, self.capacity) || index >= self.next {
			return Err(Error::Sequence);
		}
		self.slots[api::slot(index, self.capacity)?]
			.as_ref()
			.ok_or(Error::Sequence)
	}

	/// Subscribe at the live edge, before publishing the first desired packet.
	pub fn subscribe(&self, media: Stream, rtx: Stream, time_offset: u32) -> Result<ViewerCursor, Error> {
		if media.ssrc == rtx.ssrc
			|| media.payload_type == rtx.payload_type
			|| media.payload_type > 127
			|| rtx.payload_type > 127
		{
			return Err(Error::Rtp);
		}
		Ok(ViewerCursor {
			identity: self.identity.clone(),
			media,
			rtx,
			next: self.next,
			first: self.next,
			offset: api::offset(self.next, media.first_sequence),
			time_offset,
		})
	}
}

impl Nack {
	/// PID, then the indicated BLP bits, including wrap from 65535 to 0.
	pub fn sequences(self) -> impl Iterator<Item = u16> {
		(0..=16).filter_map(move |bit| api::requested(self, bit))
	}
}

/// Write a header with extensions and no payload. RFC 8285 elements need a profile.
fn stamp(out: &mut [u8], header: api::Header, profile: u16, extensions: &[Extension<'_>]) -> Result<usize, Error> {
	let end = write_prefix(out, header, &[], profile, extensions, 0)?;
	api::finish_rtp(out, end, &[], 0)
}

impl ViewerCursor {
	fn check(&self, ring: &SharedRing) -> Result<(), Error> {
		if !Arc::ptr_eq(&self.identity, &ring.identity) {
			return Err(Error::Sequence);
		}
		Ok(())
	}

	/// Skip to the live edge, such as after lagging, before publishing the next desired
	/// packet (usually a keyframe). Both sequence spaces continue, so no number repeats
	/// on an SSRC. Packets sent before the skip can no longer be retransmitted.
	pub fn resubscribe(&mut self, ring: &SharedRing) -> Result<(), Error> {
		self.check(ring)?;
		let sequence = api::stamp(self.media, self.offset, self.next, 0, 0, false).sequence;
		self.offset = api::offset(ring.next, sequence);
		self.next = ring.next;
		self.first = ring.next;
		Ok(())
	}

	/// Write the next packet's header without consuming it. None at the live edge.
	pub(crate) fn stage<'b>(
		&self,
		ring: &'b SharedRing,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<(usize, &'b bytes::Bytes)>, Error> {
		self.check(ring)?;
		if self.next == ring.next {
			return Ok(None);
		}
		let packet = ring.get(self.next)?;
		let header = api::stamp(
			self.media,
			self.offset,
			self.next,
			packet.timestamp,
			self.time_offset,
			packet.marker,
		);
		let n = stamp(out, header, profile, extensions)?;
		Ok(Some((n, &packet.payload)))
	}

	/// The staged packet left.
	pub(crate) fn advance(&mut self) -> Result<(), Error> {
		self.next = api::advance(self.next)?;
		Ok(())
	}

	/// Write the header to retransmit `sequence` with, without consuming its RTX sequence number.
	pub(crate) fn stage_retransmit<'b>(
		&self,
		ring: &'b SharedRing,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<(usize, &'b bytes::Bytes)>, Error> {
		self.check(ring)?;
		let Some(index) = api::lookup(
			self.next,
			self.first.max(api::oldest(ring.next, ring.capacity)),
			self.offset,
			sequence,
		) else {
			return Ok(None);
		};
		let packet = ring.get(index)?;
		let header = api::stamp(
			self.rtx,
			self.rtx.first_sequence,
			0,
			packet.timestamp,
			self.time_offset,
			packet.marker,
		);
		let n = stamp(out, header, profile, extensions)?;
		Ok(Some((n, &packet.payload)))
	}

	/// The staged retransmission left.
	pub(crate) fn advance_retransmit(&mut self) {
		self.rtx.first_sequence = api::next_sequence(self.rtx.first_sequence);
	}

	/// Stamp the next packet, with per-viewer header extensions as in `RtpPacket`
	/// (profile 0 and no elements for none). Short scratch never consumes a packet. A
	/// lagging cursor gets Sequence and must `resubscribe` at a suitable frame boundary.
	///
	/// This is for a transport that needs no encryption. [`SrtpSender::send`](crate::SrtpSender::send)
	/// seals as well.
	pub fn send<'a, 'b>(
		&mut self,
		ring: &'b SharedRing,
		profile: u16,
		extensions: &[Extension<'_>],
		scratch: &'a mut [u8],
	) -> Result<Option<Transmission<'a, 'b>>, Error> {
		let Some((n, payload)) = self.stage(ring, profile, extensions, scratch)? else {
			return Ok(None);
		};
		self.advance()?;
		Ok(Some(Transmission {
			header: &scratch[..n],
			payload,
			osn: None,
		}))
	}

	/// Retransmit only a previously sent packet still in history. The RTX
	/// sequence advances independently and the OSN belongs to this viewer.
	pub fn retransmit<'a, 'b>(
		&mut self,
		ring: &'b SharedRing,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		scratch: &'a mut [u8],
	) -> Result<Option<Transmission<'a, 'b>>, Error> {
		let Some((n, payload)) = self.stage_retransmit(ring, sequence, profile, extensions, scratch)? else {
			return Ok(None);
		};
		self.advance_retransmit();
		Ok(Some(Transmission {
			header: &scratch[..n],
			payload,
			osn: Some(api::write_osn(sequence)),
		}))
	}
}
