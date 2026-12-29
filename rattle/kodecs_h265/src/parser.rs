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
struct ParserState {
	vps: [Option<Arc<Vps>>; 16],
	sps: [Option<StoredSps>; 16],
	pps: [Option<StoredPps>; 64],
}

impl ParserState {
	fn new() -> Self {
		Self {
			vps: std::array::from_fn(|_| None),
			sps: std::array::from_fn(|_| None),
			pps: std::array::from_fn(|_| None),
		}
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

	pub fn pps(&self, id: u8) -> Option<Arc<Pps>> {
		self.state
			.pps
			.get(id as usize)
			.and_then(|it| it.as_ref().map(|it| Arc::clone(&it.parsed)))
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
				if nalu.layer() == 0
					&& let Ok(id) = Sps::peek_id(nalu)
				{
					Arc::make_mut(&mut self.state).sps[id as usize] = None;
				}
				return Err(error);
			}
		};
		let id = view.seq_parameter_set_id;
		let sps = Arc::new(view);
		if let Some(slot) = Arc::make_mut(&mut self.state).sps.get_mut(id as usize) {
			*slot = Some(StoredSps {
				checked: Arc::new(checked),
				parsed: Arc::clone(&sps),
			});
		}
		for stored in Arc::make_mut(&mut self.state).pps.iter_mut().flatten() {
			if stored.sps_id == id {
				stored.stale = true;
			}
		}
		Ok(id)
	}

	pub fn parse_pps(&mut self, nalu: &Nalu<'_>) -> Result<u8, ParseError> {
		expect_kind(nalu, PPS)?;
		if nalu.data().len() > self.max_bytes {
			return Err(ParseError::Budget);
		}
		if nalu.layer() != 0 {
			return Err(ParseError::Unsupported("a layer above the base layer"));
		}
		let id = Pps::peek_id(nalu)?;
		let (sps_id, payload) = match crate::pps_syntax(nalu) {
			Ok(value) => value,
			Err(error) => {
				if nalu.layer() == 0 {
					Arc::make_mut(&mut self.state).pps[id as usize] = None;
				}
				return Err(error);
			}
		};
		let Some(sps) = self.state.sps.get(sps_id as usize).and_then(|it| it.as_ref()) else {
			if nalu.layer() == 0 {
				Arc::make_mut(&mut self.state).pps[id as usize] = None;
			}
			return Err(ParseError::MissingSps(sps_id));
		};
		let (checked, view, syntax) = match crate::checked_pps(&payload, &sps.checked) {
			Ok(value) => value,
			Err(error) => {
				if nalu.layer() == 0 {
					Arc::make_mut(&mut self.state).pps[id as usize] = None;
				}
				return Err(error);
			}
		};
		let pps = Arc::new(view);
		if let Some(slot) = Arc::make_mut(&mut self.state).pps.get_mut(id as usize) {
			*slot = Some(StoredPps {
				syntax: Arc::new(syntax),
				sps_id,
				checked: Arc::new(checked),
				parsed: Arc::clone(&pps),
				stale: false,
			});
		}
		Ok(id)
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
		Ok(Unit::Pps {
			pps: self.pps(id).expect("stored PPS"),
			nalu,
		})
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
		self.refresh_pps(pps_id)?;
		let pps = self
			.state
			.pps
			.get(pps_id as usize)
			.and_then(|it| it.as_ref())
			.ok_or(ParseError::MissingPps(pps_id))?;
		let sps = self
			.state
			.sps
			.get(pps.sps_id as usize)
			.and_then(|it| it.as_ref())
			.ok_or(ParseError::MissingSps(pps.sps_id))?;
		let header = crate::parse_slice(nalu, &sps.checked, &pps.checked)?;
		Ok((header, Arc::clone(&sps.parsed), Arc::clone(&pps.parsed)))
	}

	fn refresh_pps(&mut self, id: u8) -> Result<(), ParseError> {
		let Some(stored) = self.state.pps.get(id as usize).and_then(|it| it.as_ref()) else {
			return Err(ParseError::MissingPps(id));
		};
		if !stored.stale {
			return Ok(());
		}
		let syntax = Arc::clone(&stored.syntax);
		let sps_id = stored.sps_id;
		let sps = self
			.state
			.sps
			.get(sps_id as usize)
			.and_then(|it| it.as_ref())
			.ok_or(ParseError::MissingSps(sps_id))?;
		let (checked, view) = crate::reread_pps(&syntax, &sps.checked)?;
		let parsed = Arc::new(view);
		if let Some(slot) = Arc::make_mut(&mut self.state).pps.get_mut(id as usize) {
			*slot = Some(StoredPps {
				syntax,
				sps_id,
				checked: Arc::new(checked),
				parsed,
				stale: false,
			});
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
