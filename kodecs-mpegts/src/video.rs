//! PES-independent access-unit ownership for the TS importer.
//!
//! This assembler owns PES stamps at the byte where an AU begins. The public
//! elementary splitters keep their caller-supplied complete-frame timestamp mode.

use crate::engine::{self, AssemblyError, Boundary, DescriptorError, Header, NalAction, Pictures};
use crate::error::{Error, Result, malformed};
use crate::pes::{Pes, Retained};
use crate::work::work;
use bytes::Bytes;
pub use timing::Clock;
pub use timing::Timestamp;

const START_CODE: Bytes = Bytes::from_static(&[0, 0, 0, 1]);

fn assembly_error(error: AssemblyError) -> Error {
	match error {
		AssemblyError::MissingCode => malformed!("missing Annex B start code"),
		AssemblyError::InvalidCode => malformed!("invalid Annex B start code"),
		AssemblyError::Unassigned => malformed!("unassigned Annex B start code"),
		AssemblyError::MissingSpan => malformed!("missing PES span"),
		AssemblyError::MissingStart => malformed!("missing picture start"),
		AssemblyError::OutOfMemory => Error::OutOfMemory,
	}
}

#[derive(Clone, Copy)]
#[non_exhaustive]
/// Codec whose Annex B byte stream is being assembled.
pub enum Codec {
	/// H.264 video.
	Avc,
	/// H.265 video.
	Hevc,
}

impl Codec {
	/// Whether this NAL begins a picture or its leading non-VCL data
	/// (H.264 7.4.1.2.3, H.265 7.4.2.4.4 and F.7.4.2.4.4), and whether it is a slice.
	fn boundary(self, nal: &[u8]) -> Result<(bool, bool)> {
		match self {
			Self::Avc => kodecs_h264::au_boundary(nal).map_err(|err| malformed!("invalid AVC NAL boundary: {err}")),
			Self::Hevc => kodecs_h265::au_boundary(nal).map_err(|err| malformed!("invalid HEVC NAL boundary: {err}")),
		}
	}
}

/// A complete access unit retaining its share of the program budget.
pub struct Unit {
	/// Annex B NAL units in decoding order.
	pub data: Bytes,
	/// Explicit presentation timestamp, when available.
	pub pts: Option<Timestamp>,
	/// Signalled reorder delay in 90 kHz ticks.
	pub reorder: Option<u64>,
	/// Whether the unit ends the coded sequence.
	pub end_sequence: bool,
	// Charges remain live while the caller parses and publishes this AU.
	_retained: Retained,
}

mod timing;

/// Incremental Annex B access-unit assembler for one elementary stream.
pub struct Assembly {
	/// Timing state for the next emitted unit.
	pub clock: timing::Clock,
	codec: Codec,
	tail: Vec<u8>,
	// Defer compaction until another PES needs to join an incomplete NAL.
	spent: usize,
	// Canonical NALs at the front of tail need no assembly buffer. While
	// kept > 0, current is empty and only tail[kept..spent] is disposable.
	kept: usize,
	// An explicit end must survive a refused allocation at emission.
	pending_end: Option<bool>,
	// Once a scan needs more bytes, a new four-byte prefix terminates
	// that NAL without touching either PES allocation.
	scanned: bool,
	following: Vec<u8>,
	pictures: Pictures,
	current: Vec<u8>,
	retained: Option<Retained>,
}

/// The bytes of `tail` between offsets that the core found in it.
fn staged(tail: &[u8], range: impl std::slice::SliceIndex<[u8], Output = [u8]>) -> Result<&[u8]> {
	tail.get(range).ok_or_else(|| malformed!("missing Annex B start code"))
}

impl Assembly {
	/// Begin a new elementary stream.
	pub fn new(codec: Codec) -> Self {
		Self {
			clock: timing::Clock::default(),
			codec,
			tail: Vec::new(),
			spent: 0,
			kept: 0,
			pending_end: None,
			scanned: false,
			following: Vec::new(),
			pictures: Pictures::new(matches!(codec, Codec::Hevc)),
			current: Vec::new(),
			retained: None,
		}
	}

	/// Transfer a PES or PES fragment and its reservation into this assembler.
	pub fn push(&mut self, pending: Pes) -> Result<()> {
		if pending.data.is_empty() {
			return Ok(());
		}
		if let Some(retained) = &self.retained {
			retained.check_budget(&pending.retained)?;
		}
		// With a three-byte prefix the previous PES's last zero may belong
		// to the delimiter. Keep the ordinary joint scan in that case.
		let (buffer, kept, spent) =
			if !self.following.is_empty() || (self.scanned && pending.data.starts_with(&START_CODE)) {
				(&mut self.following, 0, 0)
			} else {
				(&mut self.tail, self.kept, self.spent)
			};
		let discard = spent.saturating_sub(kept);
		let empty = discard == buffer.len();
		if !empty {
			buffer
				.try_reserve(pending.data.len().saturating_sub(discard))
				.map_err(|_| Error::OutOfMemory)?;
		}
		// After the core has allocated the span, joining the data and its
		// reservation must not allocate or fail halfway through.
		self.pictures
			.push(pending.data.len(), pending.continuation, pending.pts, pending.dts)
			.map_err(assembly_error)?;
		if let Some(retained) = &mut self.retained {
			retained.absorb(pending.retained);
		} else {
			self.retained = Some(pending.retained);
		}
		if empty {
			*buffer = pending.data;
		} else {
			buffer.drain(kept..spent);
			buffer.extend_from_slice(&pending.data);
		}
		if self.following.is_empty() {
			self.spent = kept;
		}
		self.scanned = false;
		self.account()
	}

	fn account(&mut self) -> Result<()> {
		if let Some(retained) = &mut self.retained {
			let (bytes, units) = self.pictures.charges(
				self.tail
					.len()
					.saturating_sub(self.spent)
					.saturating_add(self.following.len()),
				self.current.len().saturating_add(self.kept),
			);
			retained.resize(bytes, units)?;
		}
		Ok(())
	}

	/// Return one AU at a time so later parameter sets cannot precede its validation.
	pub fn next(&mut self, eof: bool) -> Result<Option<Unit>> {
		loop {
			if let Some(sequence) = self.pending_end {
				return self.emit(sequence);
			}
			if self.spent == self.tail.len() && !self.following.is_empty() {
				self.tail = std::mem::take(&mut self.following);
				self.spent = 0;
			}
			let tail = staged(&self.tail, self.spent..)?;
			if tail.is_empty() {
				return if eof { self.emit(false) } else { Ok(None) };
			}
			let found = if self.pictures.acquiring() {
				let found = engine::find_start_code(tail);
				work(found.unwrap_or(tail.len()));
				found
			} else {
				None
			};
			let start = match self.pictures.header(tail, found, eof).map_err(assembly_error)? {
				Header::Wait => return Ok(None),
				Header::Discard(len) => {
					self.spent = self.spent.saturating_add(len);
					self.account()?;
					continue;
				}
				Header::Read(start) => start,
			};
			let (first, slice) = self.codec.boundary(staged(tail, start..)?)?;
			let from = match self.pictures.begin(start, first, slice).map_err(assembly_error)? {
				Boundary::Emit => return self.emit(false),
				Boundary::Orphan => {
					self.kept = 0;
					self.current = Vec::new();
					self.spent = self.spent.saturating_add(start);
					self.account()?;
					continue;
				}
				Boundary::Scan(from) => from,
			};
			self.account()?;
			let tail = staged(&self.tail, self.spent..)?;
			let rest = staged(tail, from..)?;
			let found = engine::find_start_code(rest);
			work(found.unwrap_or(rest.len()));
			let Some(end) = self.pictures.end(from, rest, found, eof || !self.following.is_empty()) else {
				self.scanned = true;
				self.account()?;
				return Ok(None);
			};

			// Validate again on exactly this NAL. A following prefix can
			// otherwise supply header bytes missing from a truncated NAL.
			let nal = staged(tail, start..end)?;
			let (_, slice) = self.codec.boundary(nal)?;
			let plan = self.pictures.plan(nal, slice).map_err(assembly_error)?;
			let kept = staged(&self.tail, ..self.kept)?;
			let contiguous = self.current.is_empty() && self.kept == self.spent && start == START_CODE.len();
			if !contiguous && matches!(plan.action, NalAction::Append | NalAction::Emit(_)) {
				// Grow only for accepted NALs, before spending any input.
				let additional = self.kept.saturating_add(START_CODE.len()).saturating_add(nal.len());
				if self.current.is_empty() {
					self.current.try_reserve_exact(additional)
				} else {
					self.current.try_reserve(additional)
				}
				.map_err(|_| Error::OutOfMemory)?;
			}
			self.pictures.consume(plan, end).map_err(assembly_error)?;
			self.scanned = false;
			self.spent = self.spent.saturating_add(end);
			match plan.action {
				NalAction::Skip => {}
				NalAction::Append | NalAction::Emit(_) if contiguous => self.kept = self.spent,
				NalAction::Append | NalAction::Emit(_) => {
					self.current.extend_from_slice(kept);
					self.kept = 0;
					self.current.extend_from_slice(&START_CODE);
					self.current.extend_from_slice(nal);
				}
				NalAction::Clear(sequence) => {
					self.current = Vec::new();
					self.kept = 0;
					if sequence {
						self.clock.reset();
					}
				}
			}
			if self.spent == self.tail.len() {
				if self.kept != 0 {
					self.current = std::mem::take(&mut self.tail);
					self.current.truncate(self.kept);
				} else {
					self.tail = Vec::new();
				}
				self.spent = 0;
				self.kept = 0;
			}
			if let NalAction::Emit(sequence) = plan.action {
				self.pending_end = Some(sequence);
			}
			self.account()?;
		}
	}

	fn emit(&mut self, end_sequence: bool) -> Result<Option<Unit>> {
		if !self.pictures.has_slice() {
			return Ok(None);
		}
		// Bytes::from(Vec) allocates a shared header infallibly if the Vec
		// has spare capacity. Compact before taking the stamp, so a refusal
		// is retryable and the allocation matches the retained byte charge.
		if self.kept != 0 || self.current.len() != self.current.capacity() {
			let source = if self.kept != 0 {
				staged(&self.tail, ..self.kept)?
			} else {
				self.current.as_slice()
			};
			let mut exact = Vec::new();
			exact.try_reserve_exact(source.len()).map_err(|_| Error::OutOfMemory)?;
			exact.extend_from_slice(source);
			self.current = exact;
			self.kept = 0;
		}
		let stamp = self
			.pictures
			.take()
			.map_err(assembly_error)?
			.ok_or_else(|| malformed!("missing picture start"))?;
		self.pending_end = None;
		let data = Bytes::from(std::mem::take(&mut self.current));
		let retained = self
			.retained
			.as_mut()
			.ok_or_else(|| malformed!("missing picture reservation"))?
			.take(data.len(), 1);
		Ok(Some(Unit {
			data,
			pts: stamp.pts.map(Timestamp::Ticks),
			reorder: stamp.reorder,
			end_sequence,
			_retained: retained,
		}))
	}

	/// Release everything buffered at end of input.
	pub fn finish(&mut self) {
		*self = Self::new(self.codec);
	}

	/// Discard incomplete pictures and restart timing after a discontinuity.
	pub fn reset(&mut self) {
		self.clock.reset();
		self.tail = Vec::new();
		self.following = Vec::new();
		self.scanned = false;
		self.spent = 0;
		self.kept = 0;
		self.pending_end = None;
		self.pictures = Pictures::new(matches!(self.codec, Codec::Hevc));
		self.current = Vec::new();
		self.retained = None;
	}
}

/// One proportional AVC clock must be declared explicitly by the TS descriptor;
/// an SPS fixed frame rate alone says nothing about numeric POC distance.
pub fn temporal_poc(descriptors: &[crate::descriptor::Descriptor]) -> Result<bool> {
	let mut proportional = false;
	for descriptor in descriptors.iter().filter(|d| d.tag == 0x2a) {
		proportional |= engine::temporal_poc(&descriptor.data).map_err(|error| match error {
			DescriptorError::Truncated => malformed!("truncated AVC timing descriptor"),
			DescriptorError::Length => malformed!("invalid AVC timing descriptor length"),
		})?;
	}
	Ok(proportional)
}

#[cfg(test)]
mod test;
