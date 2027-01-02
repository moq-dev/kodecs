//! The safe, shared parameter-set parser shell over [`api::Parser`].

use std::sync::Arc;

use crate::{Nalu, ParseError, Pps, SliceHeader, Sps, Units, Vps, api};

/// A parsed NAL unit and the parameter sets it used.
#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Unit<'a> {
	Vps {
		vps: Arc<Vps>,
		nalu: Nalu<'a>,
	},
	Sps {
		sps: Arc<Sps>,
		nalu: Nalu<'a>,
	},
	Pps {
		pps: Arc<Pps>,
		nalu: Nalu<'a>,
	},
	/// A PPS that came before its SPS. The parser reads it once [`Parser::parse_sps`] stores that
	/// SPS, and drops it then if it is malformed.
	PendingPps {
		id: u8,
		sps_id: u8,
		nalu: Nalu<'a>,
	},
	Slice {
		nalu: Nalu<'a>,
		header: SliceHeader,
		sps: Arc<Sps>,
		pps: Arc<Pps>,
	},
	EndOfSequence {
		nalu: Nalu<'a>,
	},
	EndOfBitstream {
		nalu: Nalu<'a>,
	},
	Unsupported {
		nalu: Nalu<'a>,
	},
	Other {
		nalu: Nalu<'a>,
	},
}

struct ParserState {
	core: api::Parser,
	vps: [Option<Arc<Vps>>; 16],
	sps: [Option<Arc<Sps>>; 16],
	pps: [Option<Arc<Pps>>; 64],
}

impl ParserState {
	fn new(max_bytes: usize) -> Self {
		Self {
			core: api::Parser::new(max_bytes),
			vps: std::array::from_fn(|_| None),
			sps: std::array::from_fn(|_| None),
			pps: std::array::from_fn(|_| None),
		}
	}

	fn try_clone(&self) -> Result<Self, ParseError> {
		Ok(Self {
			core: self.core.copy()?,
			vps: self.vps.clone(),
			sps: self.sps.clone(),
			pps: self.pps.clone(),
		})
	}
}

/// The parameter sets a stream has sent, by id.
///
/// Cloning a parser shares the complete staging table in one `Arc`. A later
/// mutation uses copy-on-write, while every stored parameter set remains shared
/// by its own `Arc`.
#[derive(Clone)]
pub struct Parser {
	state: Arc<ParserState>,
}

impl Parser {
	pub fn new(max_bytes: usize) -> Self {
		Self {
			state: Arc::new(ParserState::new(max_bytes)),
		}
	}

	pub fn max_nal_bytes(&self) -> usize {
		self.state.core.max_nal_bytes()
	}

	pub fn vps(&self, id: u8) -> Option<Arc<Vps>> {
		if !self.state.core.has_vps(id) {
			return None;
		}
		self.state.vps.get(id as usize).and_then(Clone::clone)
	}

	pub fn sps(&self, id: u8) -> Option<Arc<Sps>> {
		if !self.state.core.has_sps(id) {
			return None;
		}
		self.state.sps.get(id as usize).and_then(Clone::clone)
	}

	/// The PPS of this id, if read against the current SPS. Replacing or evicting
	/// the SPS hides the PPS until a referring slice or a new PPS refreshes it.
	pub fn pps(&self, id: u8) -> Option<Arc<Pps>> {
		if !self.state.core.has_pps(id) {
			return None;
		}
		self.state.pps.get(id as usize).and_then(Clone::clone)
	}

	/// Frames and parses the next Annex B unit.
	pub fn next<'a>(&mut self, stream: &mut &'a [u8]) -> Result<Option<Unit<'a>>, ParseError> {
		let mut units = Units::new(stream);
		let next = units.next(self.max_nal_bytes());
		let left = units.left();
		*stream = &stream[stream.len() - left..];
		match next? {
			Some(nalu) => self.parse_unit(nalu, nalu.data().len()).map(Some),
			None => Ok(None),
		}
	}

	pub fn parse<'a>(&mut self, nal: &'a [u8]) -> Result<Unit<'a>, ParseError> {
		let nalu = Nalu::new(nal, self.max_nal_bytes())?;
		self.parse_unit(nalu, nal.len())
	}

	fn make_mut(&mut self) -> Result<&mut ParserState, ParseError> {
		if Arc::get_mut(&mut self.state).is_none() {
			let cloned = self.state.try_clone()?;
			self.state = Arc::new(cloned);
		}
		Ok(Arc::get_mut(&mut self.state).expect("unique Arc after try_clone"))
	}

	pub fn parse_unit<'a>(&mut self, nalu: Nalu<'a>, raw_bytes: usize) -> Result<Unit<'a>, ParseError> {
		if raw_bytes <= self.max_nal_bytes() && nalu.is_slice() && !self.state.core.slice_needs_refresh(&nalu) {
			let (header, sps_id, pps_id) = self.state.core.parse_slice_fresh(&nalu)?;
			let sps = self.state.sps[sps_id as usize]
				.clone()
				.ok_or(ParseError::MissingSps(sps_id))?;
			let pps = self.state.pps[pps_id as usize]
				.clone()
				.ok_or(ParseError::MissingPps(pps_id))?;
			return Ok(Unit::Slice { nalu, header, sps, pps });
		}
		let state = self.make_mut()?;
		match state.core.parse_unit_snapshot(&nalu, raw_bytes)? {
			api::SnapshotUnit::Vps(id, vps) => {
				let vps = Arc::new(vps);
				state.vps[id as usize] = Some(Arc::clone(&vps));
				Ok(Unit::Vps { vps, nalu })
			}
			api::SnapshotUnit::Sps(id, sps, activated) => {
				let sps = Arc::new(sps);
				state.sps[id as usize] = Some(Arc::clone(&sps));
				for (pps_id, pps) in activated {
					state.pps[pps_id as usize] = pps.map(Arc::new);
				}
				Ok(Unit::Sps { sps, nalu })
			}
			api::SnapshotUnit::Pps(id, pps) => {
				let pps = Arc::new(pps);
				state.pps[id as usize] = Some(Arc::clone(&pps));
				Ok(Unit::Pps { pps, nalu })
			}
			api::SnapshotUnit::PendingPps(id, sps_id) => {
				state.pps[id as usize] = None;
				Ok(Unit::PendingPps { id, sps_id, nalu })
			}
			api::SnapshotUnit::Slice {
				header,
				sps_id,
				pps_id,
				refreshed,
			} => {
				if let Some(pps) = refreshed {
					state.pps[pps_id as usize] = Some(Arc::new(pps));
				}
				let sps = state.sps[sps_id as usize]
					.clone()
					.ok_or(ParseError::MissingSps(sps_id))?;
				let pps = state.pps[pps_id as usize]
					.clone()
					.ok_or(ParseError::MissingPps(pps_id))?;
				Ok(Unit::Slice { nalu, header, sps, pps })
			}
			api::SnapshotUnit::EndOfSequence => Ok(Unit::EndOfSequence { nalu }),
			api::SnapshotUnit::EndOfBitstream => Ok(Unit::EndOfBitstream { nalu }),
			api::SnapshotUnit::Unsupported => Ok(Unit::Unsupported { nalu }),
			api::SnapshotUnit::Other => Ok(Unit::Other { nalu }),
		}
	}

	pub fn parse_vps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		let state = self.make_mut()?;
		let (id, vps) = state.core.parse_vps_snapshot(nalu)?;
		state.vps[id as usize] = Some(Arc::new(vps));
		Ok(id)
	}

	/// Stores an SPS, and reads each PPS that waited for it. A malformed one of those is dropped
	/// without failing the SPS.
	pub fn parse_sps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		let state = self.make_mut()?;
		let (id, sps, activated) = state.core.parse_sps_snapshot(nalu)?;
		state.sps[id as usize] = Some(Arc::new(sps));
		for (pps_id, pps) in activated {
			state.pps[pps_id as usize] = pps.map(Arc::new);
		}
		Ok(id)
	}

	/// Stores a PPS and returns its id. One whose SPS hasn't come yet waits for it, and
	/// [`Parser::pps`] returns `None` until then.
	///
	/// Waiting PPSs may together hold as many bytes as one NAL unit. One beyond that is
	/// [`ParseError::Budget`].
	pub fn parse_pps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		let state = self.make_mut()?;
		let (id, pps, _) = state.core.parse_pps_snapshot(nalu)?;
		state.pps[id as usize] = pps.map(Arc::new);
		Ok(id)
	}

	pub fn parse_slice(&mut self, nalu: &Nalu<'_>) -> Result<SliceHeader, ParseError> {
		if !self.state.core.slice_needs_refresh(nalu) {
			let (header, _, _) = self.state.core.parse_slice_fresh(nalu)?;
			return Ok(header);
		}
		let state = self.make_mut()?;
		let (header, _, pps_id, refreshed) = state.core.parse_slice_snapshot(nalu)?;
		if let Some(pps) = refreshed {
			state.pps[pps_id as usize] = Some(Arc::new(pps));
		}
		Ok(header)
	}
}
