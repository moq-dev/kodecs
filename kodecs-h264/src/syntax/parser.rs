//! A stream's parameter sets, and the NAL units that use them (7.3.1).

use std::fmt;
use std::sync::Arc;

use crate::api;

use super::bits::{Error, out_of_memory};
use super::nal::{Nalu, NaluHeader};
use super::pps::Pps;
use super::slice::SliceHeader;
use super::sps::Sps;

/// What a NAL unit held, borrowing its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
	target_pointer_width = "64",
	expect(
		clippy::large_enum_variant,
		reason = "boxing the header would add an allocation per slice on 64-bit targets"
	)
)]
pub enum Unit<'a> {
	/// A sequence parameter set, now stored under its id.
	Sps {
		/// The parameter set.
		sps: Arc<Sps>,
		/// The unit's bytes.
		raw: &'a [u8],
	},
	/// A picture parameter set, now stored under its id.
	Pps {
		/// The parameter set.
		pps: Arc<Pps>,
		/// The unit's bytes.
		raw: &'a [u8],
	},
	/// A slice, with the parameter sets its PPS names.
	Slice {
		/// The NAL unit header.
		nal: NaluHeader,
		/// The slice header.
		header: SliceHeader,
		/// The SPS the slice's PPS names.
		sps: Arc<Sps>,
		/// The PPS the slice names.
		pps: Arc<Pps>,
		/// The unit's bytes.
		raw: &'a [u8],
	},
	/// A slice the parser leaves unread, checked only for escaping.
	Unsupported {
		/// The NAL unit header.
		nal: NaluHeader,
		/// The unit's bytes.
		raw: &'a [u8],
	},
	/// Another NAL unit type, checked only for escaping.
	Other {
		/// The NAL unit header.
		nal: NaluHeader,
		/// The unit's bytes.
		raw: &'a [u8],
	},
}

/// What a new SPS made of the PPS of an id, or `None` if it can't read it.
type Reread = (usize, Option<Arc<Pps>>);

/// The parameter sets a stream has sent, by id.
pub struct Parser {
	// Keep the generated parser out of enclosing decoder enums.
	inner: Box<api::Parser>,
	sps: Vec<Option<Arc<Sps>>>,
	pps: Vec<Option<Arc<Pps>>>,
}

impl Clone for Parser {
	fn clone(&self) -> Self {
		Self {
			// `Clone` can't fail, so this ends as cloning any `Vec` does without memory.
			inner: Box::new(self.inner.copy().unwrap_or_else(|_| out_of_memory(size_of::<Sps>()))),
			sps: self.sps.clone(),
			pps: self.pps.clone(),
		}
	}
}

impl fmt::Debug for Parser {
	fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
		formatter
			.debug_struct("Parser")
			.field("max_nal_bytes", &self.max_nal_bytes())
			.field("sps", &self.sps)
			.field("pps", &self.pps)
			.finish()
	}
}

impl Parser {
	/// A parser that has seen no parameter sets, for NAL units of at most `max_bytes`.
	pub fn new(max_bytes: usize) -> Self {
		Self {
			inner: Box::new(api::Parser::new(max_bytes)),
			sps: vec![None; 32],
			pps: vec![None; 256],
		}
	}

	/// Current raw NAL budget, including transport padding.
	pub fn max_nal_bytes(&self) -> usize {
		self.inner.max_nal_bytes()
	}

	/// The SPS stored under `id`.
	pub fn sps(&self, id: u8) -> Option<&Arc<Sps>> {
		self.sps.get(usize::from(id))?.as_ref()
	}

	/// The PPS stored under `id`, if the SPS it names can read it.
	pub fn pps(&self, id: u8) -> Option<&Arc<Pps>> {
		self.pps.get(usize::from(id))?.as_ref()
	}

	/// Takes what the core made of a unit, keeping the references here in step with its sets. A
	/// failed unit took out at most one, so that is all this touches, and its error stands.
	fn accept<'a>(&mut self, unit: Result<api::Unit<'a>, Error>) -> Result<Unit<'a>, Error> {
		let unit = unit.and_then(|unit| {
			Ok(match unit {
				api::Unit::Sps { sps, raw } => Unit::Sps {
					sps: self.store_sps(sps)?,
					raw,
				},
				api::Unit::Pps { pps, raw } => Unit::Pps {
					pps: self.arc_pps(pps),
					raw,
				},
				api::Unit::Slice {
					nal,
					header,
					sps,
					pps,
					raw,
				} => Unit::Slice {
					nal,
					header,
					sps: self.arc_sps(sps),
					pps: self.arc_pps(pps),
					raw,
				},
				api::Unit::Unsupported { nal, raw } => Unit::Unsupported { nal, raw },
				api::Unit::Other { nal, raw } => Unit::Other { nal, raw },
			})
		});
		if unit.is_err() {
			match self.inner.take_evicted() {
				Some(api::Evicted::Sps(id)) => self.sps[usize::from(id)] = None,
				Some(api::Evicted::Pps(id)) => self.pps[usize::from(id)] = None,
				None => {}
			}
		}
		unit
	}

	/// Follows the core in storing `sps`. Without memory for the PPSs it changed, the SPS is
	/// evicted, as when the core finds none, and every PPS stays as it was.
	///
	/// Every SPS NAL starts a new parameter-set generation, including an identical retransmission. A
	/// picture that already began must reject a continuation parsed against that new generation.
	fn store_sps(&mut self, sps: Sps) -> Result<Arc<Sps>, Error> {
		let id = sps.id;
		let changed = self.changed_pps(id).inspect_err(|_| self.inner.evict_sps(id))?;
		for (id, pps) in changed {
			self.pps[id] = pps;
		}
		Ok(self.sps[usize::from(id)].insert(Arc::new(sps)).clone())
	}

	/// The PPSs that a new SPS of `sps_id` changed, invalidated or restored: only those naming it can be.
	fn changed_pps(&self, sps_id: u8) -> Result<Vec<Reread>, Error> {
		let mut changed = Vec::new();
		for (id, slot) in (0..=u8::MAX).zip(&self.pps) {
			if !self.inner.pps_names(id, sps_id) {
				continue;
			}
			let next = self.inner.pps(id)?;
			if next.as_ref() != slot.as_deref() {
				changed.try_reserve(1).map_err(|_| Error::OutOfMemory)?;
				changed.push((usize::from(id), next.map(Arc::new)));
			}
		}
		Ok(changed)
	}

	/// The stored reference to `sps`, shared by every slice until another SPS NAL replaces it.
	fn arc_sps(&mut self, sps: Sps) -> Arc<Sps> {
		let slot = &mut self.sps[usize::from(sps.id)];
		slot.get_or_insert_with(|| Arc::new(sps)).clone()
	}

	/// The stored reference to `pps`, kept when it repeats the one stored.
	fn arc_pps(&mut self, pps: Pps) -> Arc<Pps> {
		let slot = &mut self.pps[usize::from(pps.id)];
		match slot {
			Some(current) if current.as_ref() == &pps => current.clone(),
			_ => slot.insert(Arc::new(pps)).clone(),
		}
	}

	/// Frames and parses the next Annex B unit using the current stream budget.
	pub fn next<'a>(&mut self, stream: &mut &'a [u8]) -> Result<Option<Unit<'a>>, Error> {
		let (result, rest) = self.inner.next(stream);
		*stream = rest;
		match result.transpose() {
			Some(unit) => self.accept(unit).map(Some),
			None => Ok(None),
		}
	}

	/// Parses one NAL unit without its start code.
	pub fn parse<'a>(&mut self, nal: &'a [u8]) -> Result<Unit<'a>, Error> {
		let unit = self.inner.parse(nal);
		self.accept(unit)
	}

	/// Parses a caller-framed NAL unit, charging `raw_bytes` toward the stream budget.
	pub fn parse_unit<'a>(&mut self, nal: Nalu<'a>, raw_bytes: usize) -> Result<Unit<'a>, Error> {
		let unit = self.inner.parse_unit_raw(nal.raw, raw_bytes);
		self.accept(unit)
	}

	/// Parses a slice header from its unescaped RBSP, using the parameter sets held by this parser.
	/// The generated parser remains the sole syntax implementation. This shell only forwards the
	/// caller's incremental RBSP without Annex B framing or trailing-zero trimming.
	#[cfg(feature = "decode")]
	pub(crate) fn parse_slice(
		&mut self,
		rbsp: &[u8],
		nal: NaluHeader,
	) -> Result<(SliceHeader, Arc<Sps>, Arc<Pps>), Error> {
		let (header, sps, pps) = self.inner.parse_slice(rbsp, nal)?;
		Ok((header, self.arc_sps(sps), self.arc_pps(pps)))
	}
}

#[cfg(test)]
mod test;
