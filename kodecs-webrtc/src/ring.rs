//! One immutable packet per slot. A viewer owns only the mapping from
//! extended packet numbers to its independent RTP and RTX sequence spaces.
use crate::{CodecPacket, Error, Extension, Nack, api, rtp::write_prefix};
pub use api::Stream;
use std::{fmt, num::NonZeroU16, sync::Arc};

pub struct SharedRing {
	slots: Vec<Option<CodecPacket>>,
	state: api::RingState,
	identity: Arc<()>,
}

impl fmt::Debug for SharedRing {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SharedRing")
			.field("capacity", &self.capacity())
			.field("len", &self.len())
			.finish_non_exhaustive()
	}
}

/// A single logical datagram. Send the header, then the two OSN bytes when present
/// (RTX only), then the payload, or clone the Bytes handle before overwriting the history.
#[derive(Debug)]
pub struct Transmission<'a, 'b> {
	pub header: &'a [u8],
	pub payload: &'b bytes::Bytes,
	pub osn: Option<[u8; 2]>,
}

pub struct ViewerCursor {
	identity: Arc<()>,
	state: api::ViewerState,
}

impl fmt::Debug for ViewerCursor {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("ViewerCursor").finish_non_exhaustive()
	}
}

impl SharedRing {
	pub fn capacity(&self) -> usize {
		self.state.capacity()
	}
	pub fn len(&self) -> usize {
		self.state.len()
	}
	pub fn is_empty(&self) -> bool {
		self.state.is_empty()
	}
	/// At most one half-cycle of 16-bit sequence numbers can be retained.
	pub fn new(capacity: NonZeroU16) -> Result<Self, Error> {
		let state = api::RingState::new(capacity.get())?;
		let mut slots = Vec::new();
		slots
			.try_reserve_exact(state.capacity())
			.map_err(|_| Error::Allocation)?;
		slots.resize_with(state.capacity(), || None);
		Ok(Self {
			slots,
			state,
			identity: Arc::new(()),
		})
	}

	pub fn push(&mut self, packet: CodecPacket) -> Result<(), Error> {
		let at = self.state.push(packet.payload.len())?;
		self.slots[at] = Some(packet);
		Ok(())
	}

	/// Subscribe at the live edge, before publishing the first desired packet.
	pub fn subscribe(&self, media: Stream, rtx: Stream, time_offset: u32) -> Result<ViewerCursor, Error> {
		let state = self.state.subscribe(media, rtx, time_offset)?;
		Ok(ViewerCursor {
			identity: self.identity.clone(),
			state,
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

	pub(crate) fn state(&self) -> api::ViewerState {
		self.state
	}

	pub(crate) fn state_mut(&mut self) -> &mut api::ViewerState {
		&mut self.state
	}

	pub(crate) fn peek_send<'b>(&self, ring: &'b SharedRing) -> Result<Option<&'b CodecPacket>, Error> {
		self.check(ring)?;
		let Some(at) = self.state.peek_send(ring.state)? else {
			return Ok(None);
		};
		Ok(Some(ring.slots[at].as_ref().ok_or(Error::Sequence)?))
	}

	pub(crate) fn peek_retransmit<'b>(
		&self,
		ring: &'b SharedRing,
		sequence: u16,
	) -> Result<Option<&'b CodecPacket>, Error> {
		self.check(ring)?;
		let Some(at) = self.state.peek_retransmit(ring.state, sequence)? else {
			return Ok(None);
		};
		Ok(Some(ring.slots[at].as_ref().ok_or(Error::Sequence)?))
	}

	/// Skip to the live edge, such as after lagging, before publishing the next desired
	/// packet (usually a keyframe). Both sequence spaces continue, so no number repeats
	/// on an SSRC. Packets sent before the skip can no longer be retransmitted.
	pub fn resubscribe(&mut self, ring: &SharedRing) -> Result<(), Error> {
		self.check(ring)?;
		self.state.resubscribe(ring.state);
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
		let Some(packet) = self.peek_send(ring)? else {
			return Ok(None);
		};
		let header = self.state.send_header(packet.timestamp, packet.marker);
		let n = stamp(out, header, profile, extensions)?;
		Ok(Some((n, &packet.payload)))
	}

	/// The staged packet left.
	pub(crate) fn advance(&mut self) -> Result<(), Error> {
		self.state.advance_send()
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
		let Some(packet) = self.peek_retransmit(ring, sequence)? else {
			return Ok(None);
		};
		let header = self.state.retransmit_header(packet.timestamp, packet.marker);
		let n = stamp(out, header, profile, extensions)?;
		Ok(Some((n, &packet.payload)))
	}

	/// The staged retransmission left.
	pub(crate) fn advance_retransmit(&mut self) {
		self.state.advance_retransmit();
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
		if extensions.is_empty() {
			let Some(packet) = self.peek_send(ring)? else {
				return Ok(None);
			};
			let n = self
				.state
				.send_simple(packet.timestamp, packet.marker, profile, scratch)?;
			return Ok(Some(Transmission {
				header: &scratch[..n],
				payload: &packet.payload,
				osn: None,
			}));
		}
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
		if extensions.is_empty() {
			let Some(packet) = self.peek_retransmit(ring, sequence)? else {
				return Ok(None);
			};
			let n = self
				.state
				.retransmit_simple(packet.timestamp, packet.marker, profile, scratch)?;
			return Ok(Some(Transmission {
				header: &scratch[..n],
				payload: &packet.payload,
				osn: Some(api::write_osn(sequence)),
			}));
		}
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
