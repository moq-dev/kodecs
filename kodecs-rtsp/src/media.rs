//! Map the generated receiver's buffers to shared byte slices and attach the caller's clock.
use crate::{
	Error, Track, api,
	client::{copy_bytes, owned},
};
use bytes::Bytes;
use std::num::NonZeroUsize;

/// One RTCP sender report in the same stream-relative timeline as [`Frame`].
/// `ntp` is raw Q32.32 seconds, including zero for senders without a clock.
/// `timestamp` is signed ticks since the first selected RTP packet.
pub use api::SenderReport;

/// A parameter set carried in-band, excluding the Annex-B start code.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParameterSet {
	Vps(Bytes),
	Sps(Bytes),
	Pps(Bytes),
}

/// A whole video access unit, raw AAC access unit or Opus packet.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Frame<T> {
	pub data: Bytes,
	/// Signed ticks since the first selected RTP packet, in [`crate::Stream::clock_rate`].
	pub timestamp: i64,
	/// Caller time of this frame’s last media packet, even when the marker was omitted.
	pub received: T,
	/// Missing sequence numbers since the previous output, including losses
	/// that caused incomplete access units to be discarded.
	pub loss: u64,
	/// IDR or immediate recovery for AVC, BLA/IDR/CRA for HEVC. True for independent audio packets.
	pub random_access: bool,
	/// Audio duration in RTP ticks. AAC configuration is in [`crate::Codec::Aac`].
	pub samples: Option<u32>,
	/// In wire order, including repeats. These also remain in `data`. Apply
	/// them to the SDP parameter sets by their codec-specific identifiers.
	pub parameters: Vec<ParameterSet>,
}

/// One packet can complete several AAC units or delimit two consecutive video pictures.
#[derive(Debug)]
#[non_exhaustive]
pub struct Batch<T> {
	/// The latest pre-roll sender report, if the first RTP packet identified its sender.
	pub report: Option<SenderReport>,
	pub frames: Vec<Frame<T>>,
}

/// One receiver per [`crate::Event::Setup`]. After either packet method fails,
/// both return [`Error::State`] for the rest of the receiver's lifetime.
pub struct Depacketizer<T> {
	last: Option<T>,
	core: api::Receiver,
	failed: bool,
}

impl<T: Copy> Depacketizer<T> {
	/// Limit each assembled frame, including Annex-B start codes, to `max_bytes`.
	/// Divide the caller's media memory budget across the active streams.
	///
	/// A [`crate::Stream`] may be unsupported. Obtain a [`Track`] first.
	/// ```compile_fail,E0308
	/// use kodecs_rtsp::{Depacketizer, Stream};
	/// use std::num::NonZeroUsize;
	/// fn receive(stream: &Stream, limit: NonZeroUsize) {
	///     let _ = Depacketizer::<()>::new(stream, limit);
	/// }
	/// ```
	pub fn new(track: &Track, max_bytes: NonZeroUsize) -> Result<Self, Error> {
		if max_bytes.get() > isize::MAX as usize {
			return Err(Error::Limit);
		}
		Ok(Self {
			last: None,
			core: api::Receiver::new(track.stream().payload_type(), track.format, max_bytes.get()),
			failed: false,
		})
	}

	/// Number of RTP packets carrying other payload types, including other sources.
	pub fn ignored(&self) -> u64 {
		self.core.ignored()
	}

	/// Feed a complete RTP packet with the time the caller received it.
	pub fn rtp(&mut self, received: T, packet: &[u8]) -> Result<Batch<T>, Error> {
		if self.failed {
			return Err(Error::State);
		}
		self.failed = true;
		let mut batch = Batch {
			report: None,
			frames: Vec::new(),
		};
		if let Some(output) = self.core.rtp(packet)? {
			let count = output
				.units
				.len()
				.checked_add(usize::from(output.previous.is_some()))
				.ok_or(Error::Limit)?;
			batch.frames.try_reserve_exact(count).map_err(|_| Error::OutOfMemory)?;
			if let Some(unit) = output.previous {
				batch.frames.push(frame(unit, self.last.ok_or(Error::State)?)?);
			}
			for unit in output.units {
				batch.frames.push(frame(unit, received)?);
			}
			self.last = Some(received);
			batch.report = output.report;
		}
		self.failed = false;
		Ok(batch)
	}

	/// Feed an RTCP packet, possibly compound. Before the first RTP packet the
	/// latest sender report is held for [`Batch::report`].
	pub fn rtcp(&mut self, packet: &[u8]) -> Result<Vec<SenderReport>, Error> {
		if self.failed {
			return Err(Error::State);
		}
		self.failed = true;
		let reports = self.core.rtcp(packet)?;
		self.failed = false;
		Ok(reports)
	}
}

fn frame<T>(unit: api::Unit, received: T) -> Result<Frame<T>, Error> {
	let mut parameters = Vec::new();
	parameters
		.try_reserve_exact(unit.parameters.len())
		.map_err(|_| Error::OutOfMemory)?;
	let data = owned(unit.data)?;
	for set in unit.parameters {
		// Slicing a promotable Bytes would allocate an infallible reference count.
		let nal = copy_bytes(data.get(set.start..set.end).ok_or(Error::State)?)?;
		parameters.push(match set.kind {
			api::Kind::Vps => ParameterSet::Vps(nal),
			api::Kind::Sps => ParameterSet::Sps(nal),
			api::Kind::Pps => ParameterSet::Pps(nal),
		});
	}
	Ok(Frame {
		data,
		timestamp: unit.timestamp,
		received,
		loss: unit.loss,
		random_access: unit.random_access,
		samples: unit.samples,
		parameters,
	})
}
