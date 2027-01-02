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
	pending: [Option<Arc<Vec<u8>>>; 64],
}

impl ParserState {
	fn new(max_bytes: usize) -> Self {
		Self {
			core: api::Parser::new(max_bytes),
			vps: [const { None }; 16],
			sps: [const { None }; 16],
			pps: [const { None }; 64],
			pending: [const { None }; 64],
		}
	}

	fn try_clone(&self) -> Result<Self, ParseError> {
		Ok(Self {
			core: self.core.copy()?,
			vps: self.vps.clone(),
			sps: self.sps.clone(),
			pps: self.pps.clone(),
			pending: self.pending.clone(),
		})
	}
}

/// The parameter sets a stream has sent, by id.
///
/// Cloning a parser shares the complete staging table in one `Arc`. A later
/// mutation uses copy-on-write on the bounded SPS/PPS core, while stored VPSs,
/// parameter-set snapshots, and waiting PPS payloads stay shared by their own
/// `Arc`s. Allocation failure leaves stored sets unchanged.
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

	fn admit_kind(&self, nalu: &Nalu<'_>, expected: u8) -> Result<(), ParseError> {
		if nalu.kind() != expected {
			return Err(ParseError::NalType(nalu.kind()));
		}
		if nalu.data().len() > self.max_nal_bytes() {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		Ok(())
	}

	pub fn vps(&self, id: u8) -> Option<Arc<Vps>> {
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

	fn parse_slice_inner(&mut self, nalu: &Nalu<'_>) -> Result<(SliceHeader, u8, u8), ParseError> {
		if self.state.core.slice_needs_refresh(nalu) {
			let state = self.make_mut()?;
			if let Some((pps_id, pps)) = state.core.refresh_slice_pps(nalu)? {
				state.pps[pps_id as usize] = Some(Arc::new(pps));
			}
		}
		self.state.core.parse_slice_fresh(nalu)
	}

	fn parse_pps_inner(&mut self, nalu: &Nalu<'_>) -> Result<(u8, Option<Arc<Pps>>, u8), ParseError> {
		self.admit_kind(nalu, 34)?;
		let id = Pps::peek_id(nalu)?;
		let state = self.make_mut()?;
		match state.core.parse_pps_snapshot(nalu) {
			Ok((id, pps, pending_sps, pending_payload)) => {
				if let Some(pps) = pps {
					let pps = Arc::new(pps);
					state.pps[id as usize] = Some(Arc::clone(&pps));
					state.pending[id as usize] = None;
					Ok((id, Some(pps), pending_sps))
				} else {
					state.pps[id as usize] = None;
					state.pending[id as usize] = pending_payload.map(Arc::new);
					Ok((id, None, pending_sps))
				}
			}
			Err(error) => {
				if error != ParseError::OutOfMemory {
					state.pps[id as usize] = None;
					state.pending[id as usize] = None;
				}
				Err(error)
			}
		}
	}

	pub fn parse_unit<'a>(&mut self, nalu: Nalu<'a>, raw_bytes: usize) -> Result<Unit<'a>, ParseError> {
		if raw_bytes > self.max_nal_bytes() || nalu.data().len() > self.max_nal_bytes() {
			return Err(ParseError::Budget);
		}
		match nalu.kind() {
			32 => {
				let id = self.parse_vps(&nalu)?;
				let vps = self.state.vps[id as usize].clone().expect("stored VPS");
				Ok(Unit::Vps { vps, nalu })
			}
			33 => {
				let id = self.parse_sps(&nalu)?;
				let sps = self.state.sps[id as usize].clone().expect("stored SPS");
				Ok(Unit::Sps { sps, nalu })
			}
			34 => match self.parse_pps_inner(&nalu)? {
				(_, Some(pps), _) => Ok(Unit::Pps { pps, nalu }),
				(id, None, sps_id) => Ok(Unit::PendingPps { id, sps_id, nalu }),
			},
			36 => Ok(Unit::EndOfSequence { nalu }),
			37 => Ok(Unit::EndOfBitstream { nalu }),
			_ if nalu.is_slice() => {
				let (header, sps_id, pps_id) = self.parse_slice_inner(&nalu)?;
				let sps = self.state.sps[sps_id as usize]
					.clone()
					.ok_or(ParseError::MissingSps(sps_id))?;
				let pps = self.state.pps[pps_id as usize]
					.clone()
					.ok_or(ParseError::MissingPps(pps_id))?;
				Ok(Unit::Slice { nalu, header, sps, pps })
			}
			kind if kind < 32 => Ok(Unit::Unsupported { nalu }),
			_ => Ok(Unit::Other { nalu }),
		}
	}

	/// Stores a VPS and returns its id. A malformed one removes the one it would replace;
	/// allocation failure leaves stored sets unchanged.
	pub fn parse_vps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		self.admit_kind(nalu, 32)?;
		match Vps::parse(nalu) {
			Ok(vps) => {
				let id = vps.video_parameter_set_id;
				let state = self.make_mut()?;
				state.vps[id as usize] = Some(Arc::new(vps));
				Ok(id)
			}
			Err(error) => {
				if error != ParseError::OutOfMemory
					&& let Some(&first) = nalu.payload().first()
				{
					let id = (first / 16) as usize;
					if self.state.vps[id].is_some() {
						self.make_mut()?.vps[id] = None;
					}
				}
				Err(error)
			}
		}
	}

	/// Stores an SPS, and reads each PPS that waited for it. A malformed one of those is dropped
	/// without failing the SPS.
	pub fn parse_sps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		self.admit_kind(nalu, 33)?;
		let state = self.make_mut()?;
		let mut pending = api::PendingSlices::empty();
		for (id, payload) in state.pending.iter().enumerate() {
			if let Some(payload) = payload {
				pending = pending.with(id, payload.as_slice());
			}
		}
		match state.core.parse_sps_snapshot(nalu, &pending) {
			Ok((id, sps, activated)) => {
				state.sps[id as usize] = Some(Arc::new(sps));
				for (pps_id, pps) in activated {
					state.pending[pps_id as usize] = None;
					state.pps[pps_id as usize] = pps.map(Arc::new);
				}
				Ok(id)
			}
			Err(error) => {
				if let Ok(id) = Sps::peek_id(nalu)
					&& !state.core.has_sps(id)
				{
					state.sps[id as usize] = None;
				}
				Err(error)
			}
		}
	}

	/// Stores a PPS and returns its id. One whose SPS hasn't come yet waits for it, and
	/// [`Parser::pps`] returns `None` until then.
	///
	/// Waiting PPSs may together hold as many bytes as one NAL unit. One beyond that is
	/// [`ParseError::Budget`].
	pub fn parse_pps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		let (id, _, _) = self.parse_pps_inner(nalu)?;
		Ok(id)
	}

	pub fn parse_slice(&mut self, nalu: &Nalu<'_>) -> Result<SliceHeader, ParseError> {
		let (header, _, _) = self.parse_slice_inner(nalu)?;
		Ok(header)
	}
}
