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

	/// Refreshes the compatibility references after an operation that may replace or evict sets.
	/// One there is no memory to copy is left out rather than stale, and fails the refresh.
	fn refresh(&mut self) -> Result<(), Error> {
		let mut refreshed = Ok(());
		for (id, slot) in self.sps.iter_mut().enumerate() {
			let next = self.inner.sps(u8::try_from(id).expect("32 SPS entries"));
			let next = next.unwrap_or_else(|error| {
				refreshed = Err(error);
				None
			});
			let keep = next
				.as_ref()
				.and_then(|sps| slot.as_ref().filter(|current| current.as_ref() == sps).cloned());
			*slot = keep.or_else(|| next.map(Arc::new));
		}
		self.refresh_pps().and(refreshed)
	}

	// Replacing an SPS can change, invalidate or restore any PPS that names it.
	fn refresh_pps(&mut self) -> Result<(), Error> {
		let mut refreshed = Ok(());
		for (id, slot) in self.pps.iter_mut().enumerate() {
			let next = self.inner.pps(u8::try_from(id).expect("256 PPS entries"));
			let next = next.unwrap_or_else(|error| {
				refreshed = Err(error);
				None
			});
			let keep = next
				.as_ref()
				.and_then(|pps| slot.as_ref().filter(|current| current.as_ref() == pps).cloned());
			*slot = keep.or_else(|| next.map(Arc::new));
		}
		refreshed
	}

	fn cache_unit(&mut self, unit: &api::Unit<'_>) -> Result<(), Error> {
		match unit {
			// Every SPS NAL starts a new parameter-set generation, including an
			// identical retransmission. A picture that already began must reject a
			// continuation parsed against that new generation.
			api::Unit::Sps { sps, .. } => {
				self.sps[usize::from(sps.id)] = Some(Arc::new(sps.clone()));
				self.refresh_pps()?;
			}
			api::Unit::Pps { pps, .. } => {
				self.arc_pps(pps.clone());
			}
			api::Unit::Slice { .. } | api::Unit::Unsupported { .. } | api::Unit::Other { .. } => {}
		}
		Ok(())
	}

	/// The stored reference to `sps`. Refills a slot that a refresh had no memory for, so that later
	/// slices share one.
	fn arc_sps(&mut self, sps: Sps) -> Arc<Sps> {
		let slot = &mut self.sps[usize::from(sps.id)];
		slot.get_or_insert_with(|| Arc::new(sps)).clone()
	}

	/// The stored reference to `pps`, refilled as [`arc_sps`](Self::arc_sps) does.
	fn arc_pps(&mut self, pps: Pps) -> Arc<Pps> {
		let slot = &mut self.pps[usize::from(pps.id)];
		match slot {
			Some(current) if current.as_ref() == &pps => current.clone(),
			_ => slot.insert(Arc::new(pps)).clone(),
		}
	}

	fn unit<'a>(&mut self, unit: api::Unit<'a>) -> Unit<'a> {
		match unit {
			api::Unit::Sps { sps, raw } => Unit::Sps {
				sps: self.arc_sps(sps),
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
		}
	}

	/// Frames and parses the next Annex B unit using the current stream budget.
	pub fn next<'a>(&mut self, stream: &mut &'a [u8]) -> Result<Option<Unit<'a>>, Error> {
		let (result, rest) = self.inner.next(stream);
		*stream = rest;
		match result {
			Ok(Some(unit)) => {
				self.cache_unit(&unit)?;
				Ok(Some(self.unit(unit)))
			}
			Ok(None) => Ok(None),
			Err(error) => {
				self.refresh()?;
				Err(error)
			}
		}
	}

	/// Parses one NAL unit without its start code.
	pub fn parse<'a>(&mut self, nal: &'a [u8]) -> Result<Unit<'a>, Error> {
		match self.inner.parse(nal) {
			Ok(unit) => {
				self.cache_unit(&unit)?;
				Ok(self.unit(unit))
			}
			Err(error) => {
				self.refresh()?;
				Err(error)
			}
		}
	}

	/// Parses a caller-framed NAL unit, charging `raw_bytes` toward the stream budget.
	pub fn parse_unit<'a>(&mut self, nal: Nalu<'a>, raw_bytes: usize) -> Result<Unit<'a>, Error> {
		match self.inner.parse_unit_raw(nal.raw, raw_bytes) {
			Ok(unit) => {
				self.cache_unit(&unit)?;
				Ok(self.unit(unit))
			}
			Err(error) => {
				self.refresh()?;
				Err(error)
			}
		}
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
