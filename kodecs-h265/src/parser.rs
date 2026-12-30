//! The safe, shared parameter-set parser shell.

use std::sync::Arc;

use crate::{CheckedPps, CheckedSps, Nalu, ParseError, Pps, SliceHeader, Sps, SpsMetadata, Units, Vps};

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
const END_OF_SEQUENCE: u8 = 36;
const END_OF_BITSTREAM: u8 = 37;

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

#[derive(Clone)]
struct StoredSps {
	checked: Arc<CheckedSps>,
	parsed: Arc<Sps>,
}

#[derive(Clone)]
struct StoredPps {
	syntax: Arc<Vec<u8>>,
	sps_id: u8,
	checked: Arc<CheckedPps>,
	parsed: Arc<Pps>,
	stale: bool,
}

#[derive(Clone)]
enum PpsSlot {
	/// The payload of a PPS whose SPS hasn't come yet.
	Pending {
		payload: Arc<Vec<u8>>,
		sps_id: u8,
	},
	Parsed(StoredPps),
}

#[derive(Clone)]
struct ParserState {
	vps: [Option<Arc<Vps>>; 16],
	sps: [Option<StoredSps>; 16],
	pps: [Option<PpsSlot>; 64],
}

impl ParserState {
	fn new() -> Self {
		Self {
			vps: std::array::from_fn(|_| None),
			sps: std::array::from_fn(|_| None),
			pps: std::array::from_fn(|_| None),
		}
	}

	/// The bytes that every pending PPS but `id` holds.
	fn pending_bytes(&self, id: u8) -> usize {
		let others = self.pps.iter().enumerate().filter(|(i, _)| *i != id as usize);
		others
			.map(|(_, slot)| match slot {
				Some(PpsSlot::Pending { payload, .. }) => payload.len(),
				_ => 0,
			})
			.sum()
	}
}

impl StoredPps {
	fn read(payload: &[u8], sps: &StoredSps, sps_id: u8) -> Result<Self, ParseError> {
		let (checked, view, syntax) = crate::checked_pps(payload, &sps.checked)?;
		Ok(Self {
			syntax: Arc::new(syntax),
			sps_id,
			checked: Arc::new(checked),
			parsed: Arc::new(view),
			stale: false,
		})
	}
}

/// The parameter sets a stream has sent, by id.
///
/// Cloning a parser shares the complete staging table in one `Arc`. A later
/// mutation uses copy-on-write, while every stored parameter set remains shared
/// by its own `Arc`.
pub struct Parser {
	max_bytes: usize,
	state: Arc<ParserState>,
}

// The checked generated parameter-set handles use UnsafeCell internally, but Parser only
// exposes mutation through exclusive `&mut self` methods. A panic cannot leave an aliased
// mutable reference to Parser, so the public wrapper retains unwind-safety guarantees.
impl std::panic::UnwindSafe for Parser {}
impl std::panic::RefUnwindSafe for Parser {}

impl Clone for Parser {
	fn clone(&self) -> Self {
		Self {
			max_bytes: self.max_bytes,
			state: Arc::clone(&self.state),
		}
	}
}

impl Parser {
	pub fn new(max_bytes: usize) -> Self {
		Self {
			max_bytes,
			state: Arc::new(ParserState::new()),
		}
	}

	pub fn max_nal_bytes(&self) -> usize {
		self.max_bytes
	}

	pub fn vps(&self, id: u8) -> Option<Arc<Vps>> {
		self.state.vps.get(id as usize).and_then(Clone::clone)
	}

	pub fn sps(&self, id: u8) -> Option<Arc<Sps>> {
		self.state
			.sps
			.get(id as usize)
			.and_then(|it| it.as_ref().map(|it| Arc::clone(&it.parsed)))
	}

	/// The PPS of this id, or `None` while it waits for its SPS.
	pub fn pps(&self, id: u8) -> Option<Arc<Pps>> {
		match self.state.pps.get(id as usize)?.as_ref()? {
			PpsSlot::Parsed(stored) => Some(Arc::clone(&stored.parsed)),
			PpsSlot::Pending { .. } => None,
		}
	}

	/// Frames and parses the next Annex B unit.
	pub fn next<'a>(&mut self, stream: &mut &'a [u8]) -> Result<Option<Unit<'a>>, ParseError> {
		let mut units = Units::new(stream);
		let next = units.next(self.max_bytes);
		let left = units.left();
		let nalu = match next {
			Ok(Some(nalu)) => nalu,
			Ok(None) => {
				*stream = &stream[stream.len() - left..];
				return Ok(None);
			}
			Err(error) => {
				*stream = &stream[stream.len() - left..];
				return Err(error);
			}
		};
		*stream = &stream[stream.len() - left..];
		self.parse_unit(nalu, nalu.data().len()).map(Some)
	}

	pub fn parse<'a>(&mut self, nal: &'a [u8]) -> Result<Unit<'a>, ParseError> {
		let nalu = Nalu::new(nal, self.max_bytes)?;
		self.parse_unit(nalu, nal.len())
	}

	pub fn parse_unit<'a>(&mut self, nalu: Nalu<'a>, raw_bytes: usize) -> Result<Unit<'a>, ParseError> {
		if raw_bytes > self.max_bytes || nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		match nalu.kind() {
			VPS => self.parse_vps_unit(nalu),
			SPS => self.parse_sps_unit(nalu),
			PPS => self.parse_pps_unit(nalu),
			END_OF_SEQUENCE => Ok(Unit::EndOfSequence { nalu }),
			END_OF_BITSTREAM => Ok(Unit::EndOfBitstream { nalu }),
			kind if nalu.is_slice() => self.parse_slice_unit(nalu, kind),
			kind if kind < 32 => Ok(Unit::Unsupported { nalu }),
			_ => Ok(Unit::Other { nalu }),
		}
	}

	pub fn parse_vps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		expect_kind(nalu, VPS)?;
		if nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		let vps = match Vps::parse(nalu) {
			Ok(vps) => vps,
			Err(error) => {
				if nalu.layer() == 0
					&& let Some(first) = nalu.payload().first()
					&& let Some(slot) = Arc::make_mut(&mut self.state).vps.get_mut((first / 16) as usize)
				{
					*slot = None;
				}
				return Err(error);
			}
		};
		let id = vps.video_parameter_set_id;
		let vps = Arc::new(vps);
		if let Some(slot) = Arc::make_mut(&mut self.state).vps.get_mut(id as usize) {
			*slot = Some(vps);
		}
		Ok(id)
	}

	/// Stores an SPS, and reads each PPS that waited for it. A malformed one of those is dropped
	/// without failing the SPS.
	pub fn parse_sps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		expect_kind(nalu, SPS)?;
		if nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		let (checked, view) = match crate::checked_sps(nalu) {
			Ok(value) => value,
			Err(error) => {
				if let Ok(id) = Sps::peek_id(nalu) {
					Arc::make_mut(&mut self.state).sps[id as usize] = None;
				}
				return Err(error);
			}
		};
		let id = view.seq_parameter_set_id;
		let sps = StoredSps {
			checked: Arc::new(checked),
			parsed: Arc::new(view),
		};
		let state = Arc::make_mut(&mut self.state);
		for slot in &mut state.pps {
			match slot {
				Some(PpsSlot::Parsed(stored)) if stored.sps_id == id => stored.stale = true,
				Some(PpsSlot::Pending { payload, sps_id }) if *sps_id == id => {
					*slot = match StoredPps::read(payload, &sps, id) {
						Ok(stored) => Some(PpsSlot::Parsed(stored)),
						// The PPS may be fine, so it keeps waiting for the SPS to come again.
						Err(ParseError::OutOfMemory) => {
							state.sps[id as usize] = None;
							return Err(ParseError::OutOfMemory);
						}
						Err(_) => None,
					};
				}
				_ => {}
			}
		}
		state.sps[id as usize] = Some(sps);
		Ok(id)
	}

	/// Stores a PPS and returns its id. One whose SPS hasn't come yet waits for it, and
	/// [`Parser::pps`] returns `None` until then.
	///
	/// Waiting PPSs may together hold as many bytes as one NAL unit. One beyond that is
	/// [`ParseError::Budget`].
	pub fn parse_pps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		expect_kind(nalu, PPS)?;
		if nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		let id = Pps::peek_id(nalu)?;
		let read = self.read_pps(id, nalu);
		let state = Arc::make_mut(&mut self.state);
		match read {
			Ok(slot) => {
				state.pps[id as usize] = Some(slot);
				Ok(id)
			}
			Err(error) => {
				state.pps[id as usize] = None;
				Err(error)
			}
		}
	}

	fn read_pps(&self, id: u8, nalu: &Nalu<'_>) -> Result<PpsSlot, ParseError> {
		let (sps_id, payload) = crate::pps_syntax(nalu)?;
		if let Some(sps) = &self.state.sps[sps_id as usize] {
			return StoredPps::read(&payload, sps, sps_id).map(PpsSlot::Parsed);
		}
		if payload.len() > self.max_bytes.saturating_sub(self.state.pending_bytes(id)) {
			return Err(ParseError::Budget);
		}
		Ok(PpsSlot::Pending {
			payload: Arc::new(payload),
			sps_id,
		})
	}

	pub fn parse_slice(&mut self, nalu: &Nalu<'_>) -> Result<SliceHeader, ParseError> {
		let (header, _, _) = self.parse_slice_inner(nalu)?;
		Ok(header)
	}

	fn parse_vps_unit<'a>(&mut self, nalu: Nalu<'a>) -> Result<Unit<'a>, ParseError> {
		let id = self.parse_vps(&nalu)?;
		Ok(Unit::Vps {
			vps: self.vps(id).expect("stored VPS"),
			nalu,
		})
	}

	fn parse_sps_unit<'a>(&mut self, nalu: Nalu<'a>) -> Result<Unit<'a>, ParseError> {
		let id = self.parse_sps(&nalu)?;
		Ok(Unit::Sps {
			sps: self.sps(id).expect("stored SPS"),
			nalu,
		})
	}

	fn parse_pps_unit<'a>(&mut self, nalu: Nalu<'a>) -> Result<Unit<'a>, ParseError> {
		let id = self.parse_pps(&nalu)?;
		match &self.state.pps[id as usize] {
			Some(PpsSlot::Parsed(stored)) => Ok(Unit::Pps {
				pps: Arc::clone(&stored.parsed),
				nalu,
			}),
			Some(PpsSlot::Pending { sps_id, .. }) => Ok(Unit::PendingPps {
				id,
				sps_id: *sps_id,
				nalu,
			}),
			None => Err(ParseError::MissingPps(id)),
		}
	}

	fn parse_slice_unit<'a>(&mut self, nalu: Nalu<'a>, _kind: u8) -> Result<Unit<'a>, ParseError> {
		let (header, sps, pps) = self.parse_slice_inner(&nalu)?;
		Ok(Unit::Slice { nalu, header, sps, pps })
	}

	fn parse_slice_inner(&mut self, nalu: &Nalu<'_>) -> Result<(SliceHeader, Arc<Sps>, Arc<Pps>), ParseError> {
		if !nalu.is_slice() {
			return Err(ParseError::NalType(nalu.kind()));
		}
		if nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		let pps_id = crate::slice_pps_id(nalu)?;
		let state = &self.state;
		let slot = state.pps.get(pps_id as usize).and_then(|it| it.as_ref());
		let (sps_id, stale) = match slot.ok_or(ParseError::MissingPps(pps_id))? {
			PpsSlot::Parsed(stored) => (stored.sps_id, stored.stale),
			PpsSlot::Pending { sps_id, .. } => return Err(ParseError::MissingSps(*sps_id)),
		};
		let sps = state.sps[sps_id as usize]
			.clone()
			.ok_or(ParseError::MissingSps(sps_id))?;
		if stale {
			self.refresh_pps(pps_id, &sps)?;
		}
		let Some(PpsSlot::Parsed(pps)) = &self.state.pps[pps_id as usize] else {
			return Err(ParseError::MissingPps(pps_id));
		};
		let header = crate::parse_slice(nalu, &sps.checked, &pps.checked)?;
		Ok((header, sps.parsed, Arc::clone(&pps.parsed)))
	}

	/// Reads a PPS again against the SPS that replaced its own, and keeps it stale on an error.
	fn refresh_pps(&mut self, id: u8, sps: &StoredSps) -> Result<(), ParseError> {
		if let Some(PpsSlot::Parsed(stored)) = &mut Arc::make_mut(&mut self.state).pps[id as usize] {
			let (checked, view) = crate::reread_pps(&stored.syntax, &sps.checked)?;
			stored.checked = Arc::new(checked);
			stored.parsed = Arc::new(view);
			stored.stale = false;
		}
		Ok(())
	}
}

fn expect_kind(nalu: &Nalu<'_>, kind: u8) -> Result<(), ParseError> {
	if nalu.kind() == kind {
		Ok(())
	} else {
		Err(ParseError::NalType(nalu.kind()))
	}
}

impl Sps {
	/// The part of the picture that is shown (7.4.3.2.1).
	pub fn visible_rectangle(&self) -> crate::Rect {
		let (x, y) = match self.chroma_array_type {
			1 => (2, 2),
			2 => (2, 1),
			_ => (1, 1),
		};
		let width = u32::from(self.pic_width_in_luma_samples);
		let height = u32::from(self.pic_height_in_luma_samples);
		let window = self
			.conformance_window
			.as_ref()
			.copied()
			.unwrap_or(crate::ConformanceWindow {
				left: 0,
				right: 0,
				top: 0,
				bottom: 0,
			});
		crate::Rect {
			min: crate::Point {
				x: x * window.left,
				y: y * window.top,
			},
			max: crate::Point {
				x: width.saturating_sub(x * window.right),
				y: height.saturating_sub(y * window.bottom),
			},
		}
	}

	/// `MaxDpbSize` (A-2).
	pub fn max_dpb_size(&self) -> usize {
		let level = match self.profile_tier_level.general_level_idc {
			30 => 36_864,
			60 => 122_880,
			63 => 245_760,
			90 => 552_960,
			93 => 983_040,
			120 | 123 => 2_228_224,
			150 | 153 | 156 => 8_912_896,
			_ => 35_651_584,
		};
		let profile = &self.profile_tier_level.general;
		let screens = profile.profile_idc == 9
			|| profile.profile_idc == 11
			|| profile.profile_compatibility_flag[9]
			|| profile.profile_compatibility_flag[11];
		let screen = screens || self.scc.as_ref().is_some_and(|it| it.curr_pic_ref_enabled_flag);
		let pictures = if screen { 7 } else { 6 };
		let size = self.pic_size_in_samples_y;
		let all = if size <= level / 4 {
			4 * pictures
		} else if size <= level / 2 {
			2 * pictures
		} else if size <= 3 * level / 4 {
			4 * pictures / 3
		} else {
			pictures
		};
		all.min(16)
	}
}

impl SpsMetadata {
	/// The part of the picture that is shown (7.4.3.2.1), using catalog fields
	/// that remain available when VUI parsing fails.
	pub fn visible_rectangle(&self) -> crate::Rect {
		let chroma = if self.separate_colour_plane_flag {
			0
		} else {
			self.chroma_format_idc
		};
		let (x, y) = match chroma {
			1 => (2, 2),
			2 => (2, 1),
			_ => (1, 1),
		};
		let window = self.conformance_window.unwrap_or(crate::ConformanceWindow {
			left: 0,
			right: 0,
			top: 0,
			bottom: 0,
		});
		crate::Rect {
			min: crate::Point {
				x: x * window.left,
				y: y * window.top,
			},
			max: crate::Point {
				x: u32::from(self.pic_width_in_luma_samples).saturating_sub(x * window.right),
				y: u32::from(self.pic_height_in_luma_samples).saturating_sub(y * window.bottom),
			},
		}
	}
}

impl Pps {
	/// Resolves HEVC's scaling-list fall-back rule (7.4.3.3.1).
	pub fn scaling_lists(&self, sps: &Sps) -> Option<crate::ScalingLists> {
		if !sps.scaling_list_enabled {
			return None;
		}
		match (&self.scaling_list, &sps.scaling_list) {
			(Some(lists), _) => Some(*lists),
			(None, Some(lists)) => Some(*lists),
			(None, None) => Some(crate::ScalingLists::inferred()),
		}
	}
}
