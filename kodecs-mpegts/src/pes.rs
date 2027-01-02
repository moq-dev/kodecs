//! Shared program budget and packetized elementary stream assembly.
use crate::clock::{ProgramClock, Span};
use crate::engine::{self, Charge, Extent, GatherError};
use crate::error::{ensure, malformed};
use crate::health::Continuation;
use crate::packet::SectionReassembler;
use crate::psi::{PesStart, pes_error};
use crate::{Error, LimitKind, Result};
use std::sync::{
	Arc,
	atomic::{AtomicUsize, Ordering},
};

/// Maximum bytes held across PES, sections and video.
pub(crate) const STAGING_BYTES_MAX: usize = 16 * 1024 * 1024;
/// Maximum held whole packets, sections and video timestamp owners.
pub(crate) const STAGING_UNITS_MAX: usize = 4096;

/// The shared retention budget of one program. Pass clones of the same `Arc<Staging>`
/// to every PID. All outstanding assemblies and emitted units share its limits.
#[derive(Default)]
pub struct Staging {
	pub(crate) bytes: AtomicUsize,
	pub(crate) units: AtomicUsize,
}

impl Staging {
	fn release(&self, charge: Charge) {
		self.bytes.fetch_sub(charge.bytes, Ordering::Relaxed);
		self.units.fetch_sub(charge.units, Ordering::Relaxed);
	}
}

/// Accounting follows ownership through flush, loss, remapping, and importer drop.
pub(crate) struct Retained {
	staging: Arc<Staging>,
	charge: Charge,
}

impl Retained {
	pub(crate) fn new(staging: Arc<Staging>) -> Self {
		Self {
			staging,
			charge: Charge::new(0, 0),
		}
	}

	pub(crate) fn grow(&mut self, bytes: usize, units: usize) -> Result<()> {
		let reserve = |used: &AtomicUsize, add: usize, max: usize| {
			if add == 0 {
				return true;
			}
			// `fetch_update` is deprecated in Rust 1.99, and its replacement needs 1.95.
			let mut held = used.load(Ordering::Relaxed);
			while let Some(sum) = engine::reserve(held, add, max) {
				match used.compare_exchange_weak(held, sum, Ordering::Relaxed, Ordering::Relaxed) {
					Ok(_) => return true,
					Err(now) => held = now,
				}
			}
			false
		};
		if !reserve(&self.staging.bytes, bytes, STAGING_BYTES_MAX) {
			return Err(Error::Limit(LimitKind::StagedBytes));
		}
		if !reserve(&self.staging.units, units, STAGING_UNITS_MAX) {
			self.staging.release(Charge::new(bytes, 0));
			return Err(Error::Limit(LimitKind::StagedUnits));
		}
		self.charge.add(Charge::new(bytes, units));
		Ok(())
	}

	pub(crate) fn resize(&mut self, bytes: usize, units: usize) -> Result<()> {
		let target = Charge::new(bytes, units);
		let more = target.over(self.charge);
		self.grow(more.bytes, more.units)?;
		self.staging.release(self.charge.over(target));
		self.charge = target;
		Ok(())
	}

	pub(crate) fn take(&mut self, bytes: usize, units: usize) -> Self {
		debug_assert!(self.charge.bytes >= bytes && self.charge.units >= units);
		Self {
			staging: self.staging.clone(),
			charge: self.charge.take(Charge::new(bytes, units)),
		}
	}

	pub(crate) fn check_budget(&self, other: &Self) -> Result<()> {
		ensure!(
			Arc::ptr_eq(&self.staging, &other.staging),
			"cannot combine different program budgets"
		);
		Ok(())
	}

	pub(crate) fn absorb(&mut self, mut other: Self) {
		debug_assert!(Arc::ptr_eq(&self.staging, &other.staging));
		self.charge.add(std::mem::replace(&mut other.charge, Charge::new(0, 0)));
	}

	fn clear(&mut self) {
		self.staging
			.release(std::mem::replace(&mut self.charge, Charge::new(0, 0)));
	}
}

impl Drop for Retained {
	fn drop(&mut self) {
		self.clear();
	}
}

/// A partial PES header, including its first byte's placement.
pub struct Header {
	/// Position on the current program clock.
	pub span: Option<Span>,
	data: Vec<u8>,
	retained: Retained,
}
impl Header {
	/// Number of header bytes buffered so far.
	pub fn buffered(&self) -> usize {
		self.data.len()
	}
	/// Buffer a new start on one PID.
	pub fn new(staging: Arc<Staging>, span: Option<Span>) -> Self {
		Self {
			span,
			data: Vec::new(),
			retained: Retained::new(staging),
		}
	}
	/// Supply one TS payload. Stop on the first complete header and route its payload with [`Pes::start`].
	pub fn push(&mut self, bytes: &[u8]) -> Result<Option<PesStart<'_>>> {
		let whole = engine::gather(&mut self.data, bytes).map_err(|error| match error {
			GatherError::Fragment => malformed!("invalid PES header fragment"),
			GatherError::Header(error) => pes_error(error),
			GatherError::OutOfMemory => Error::OutOfMemory,
		})?;
		if !whole {
			if let Err(error) = self.retained.resize(self.data.len(), 0) {
				self.data.clear();
				self.retained.clear();
				return Err(error);
			}
			return Ok(None);
		}
		// The completed header is borrowed for immediate routing. Only partial headers
		// are staged between packets.
		self.retained.clear();
		PesStart::parse(&self.data).map(Some)
	}
}

/// The part of a PES to retain, including placement for verbatim packets.
#[derive(Clone, Copy)]
pub enum Carriage {
	/// Deliver only elementary data.
	Payload,
	/// Preserve the entire packet from its start code.
	Whole(Span),
}

/// A PES or a streamed fragment. Its reservation follows the data until dropped.
pub struct Pes {
	pub(crate) retained: Retained,
	pub(crate) data: Vec<u8>,
	extent: Extent,
	/// Unwrapped 90 kHz presentation time supplied at the start.
	pub pts: Option<u64>,
	/// Original decode time in the 33-bit field.
	pub dts: Option<u64>,
	/// Position of the start code for whole-PES carriage.
	pub span: Option<Span>,
	/// True for a fragment after the first of the same PES.
	pub continuation: bool,
}
impl Pes {
	/// Payload bytes the bounded PES this was [split](Self::split) from declared, or `None` for
	/// one never split or unbounded.
	pub fn split_from(&self) -> Option<usize> {
		self.extent.split_from()
	}
	/// Start a PES on the shared program budget, trimming any TS stuffing.
	pub fn start(staging: Arc<Staging>, pes: &PesStart<'_>, pts: Option<u64>, carriage: Carriage) -> Result<Self> {
		let (header, span) = match carriage {
			Carriage::Payload => (&[][..], None),
			Carriage::Whole(span) => (pes.header, Some(span)),
		};
		let mut unit = Self {
			retained: Retained::new(staging),
			data: Vec::new(),
			extent: Extent::new(pes.data_len, header.len()).ok_or_else(|| malformed!("PES length overflow"))?,
			pts,
			dts: pes.dts,
			span,
			continuation: false,
		};
		// A payload in progress is bounded by the PID namespace and the byte budget.
		// Charge units for packets held for placement and for timestamp owners in video.
		// A payload carrying the first PTS must still be able to release a full section queue.
		unit.retained.grow(header.len(), usize::from(span.is_some()))?;
		if !engine::extend(&mut unit.data, header) {
			return Err(Error::OutOfMemory);
		}
		unit.push(pes.data)?;
		Ok(unit)
	}
	/// Append the next payload, up to the declared packet length. On an error, nothing is appended.
	pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
		let len = self.extent.room(self.data.len(), bytes.len());
		self.retained.grow(len, 0)?;
		if !engine::extend(&mut self.data, bytes.get(..len).unwrap_or(bytes)) {
			drop(self.retained.take(len, 0));
			return Err(Error::OutOfMemory);
		}
		Ok(())
	}
	/// True once a bounded PES has all its bytes.
	pub fn complete(&self) -> bool {
		self.extent.complete(self.data.len())
	}
	/// A new start or EOF would truncate this packet.
	pub fn truncated(&self) -> bool {
		self.extent.truncated(self.data.len())
	}
	/// Data accumulated since the last split.
	pub fn data(&self) -> &[u8] {
		&self.data
	}
	/// Release the completed bytes for immediate consumption.
	pub fn into_data(self) -> Vec<u8> {
		self.data
	}
	/// Stream available elementary data before the next start, keeping the remaining length.
	pub fn split(&mut self) -> Result<Self> {
		ensure!(self.span.is_none(), "whole PES cannot be split");

		let data = std::mem::take(&mut self.data);
		let split = self
			.extent
			.split_unit(data.len(), self.continuation, self.pts, self.dts);
		let retained = self.retained.take(data.len(), 0);
		self.continuation = split.next_continuation;
		self.pts = split.next_pts;
		self.dts = split.next_dts;
		Ok(Self {
			retained,
			data,
			extent: split.extent,
			pts: split.pts,
			dts: split.dts,
			span: None,
			continuation: split.continuation,
		})
	}
}

/// A section held for clock interpolation.
pub struct Section {
	/// The first byte's position, absent before the first PCR.
	pub span: Option<Span>,
	data: Vec<u8>,
	_retained: Retained,
}
impl Section {
	/// Return the section for immediate use, releasing its reservation.
	pub fn into_data(self) -> Vec<u8> {
		self.data
	}
	/// The section including its header.
	pub fn data(&self) -> &[u8] {
		&self.data
	}
}

/// Reassembles an elementary PID's sections under the same program budget as PES and video.
pub struct Sections {
	reader: SectionReassembler,
	retained: Retained,
}
impl Sections {
	/// Start one section PID on this program.
	pub fn new(staging: Arc<Staging>) -> Self {
		Self {
			reader: SectionReassembler::default(),
			retained: Retained::new(staging),
		}
	}
	/// The pending section's placement, to [place](Span::place) with the program's others.
	pub fn span(&mut self) -> Option<&mut Span> {
		self.reader.span.as_mut()
	}
	/// Consume the packet at input offset `at`, judged `continuation`, transferring reservations
	/// into all the sections it completes. `clock` places them, for a program with one.
	pub fn push(
		&mut self,
		pkt: &[u8; 188],
		continuation: Continuation,
		at: u64,
		clock: Option<&ProgramClock>,
	) -> Result<Vec<Section>> {
		if matches!(continuation, Continuation::Broken | Continuation::Corrupt) {
			self.reader.reset();
			self.retained.clear();
		}
		if self.reader.held() == 0 {
			let was_started = self.reader.started();
			let mut out = self.reader.read(pkt, continuation, at, clock)?;
			let partial = self.reader.held();
			let bytes = partial.saturating_add(out.total_bytes());
			let units = out.len().saturating_add(usize::from(partial != 0));
			let mut sections = Vec::new();
			if sections.try_reserve_exact(out.len()).is_err() {
				self.reader.restore_empty(was_started);
				return Err(Error::OutOfMemory);
			}
			if let Err(error) = self.retained.resize(bytes, units) {
				self.reader.restore_empty(was_started);
				self.retained.clear();
				return Err(error);
			}
			for index in 0..out.len() {
				let data = out.take_data(index);
				let retained = self.retained.take(data.len(), 1);
				sections.push(Section {
					span: out.place(index).map(Span::from),
					_retained: retained,
					data,
				});
			}
			return Ok(sections);
		}
		let mut next = self.reader.try_clone()?;
		let mut out = next.read(pkt, continuation, at, clock)?;
		let partial = next.held();
		let bytes = partial.saturating_add(out.total_bytes());
		let units = out.len().saturating_add(usize::from(partial != 0));
		let mut sections = Vec::new();
		sections.try_reserve_exact(out.len()).map_err(|_| Error::OutOfMemory)?;
		if let Err(error) = self.retained.resize(bytes, units) {
			self.reader.reset();
			self.retained.clear();
			return Err(error);
		}
		self.reader = next;
		for index in 0..out.len() {
			let data = out.take_data(index);
			let retained = self.retained.take(data.len(), 1);
			sections.push(Section {
				span: out.place(index).map(Span::from),
				_retained: retained,
				data,
			});
		}
		Ok(sections)
	}
}

#[cfg(any(test, feature = "fuzz"))]
impl Staging {
	/// Bytes and units currently charged across all PIDs.
	pub(crate) fn usage(&self) -> (usize, usize) {
		(self.bytes.load(Ordering::Relaxed), self.units.load(Ordering::Relaxed))
	}
}

#[cfg(test)]
mod test;
