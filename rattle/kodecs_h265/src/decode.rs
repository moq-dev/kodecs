//! The slice data of H.265 Main pictures: their coding tree units, parsed (7.3.8, 9.3).
//!
//! A [`Picture`] takes the slice segments of a coded picture in decoding order, without any missing, and each [`Segment`] reads
//! its coding tree units into a [`CodingTreeUnit`]. This is what a software decoder predicts and transforms from; it does
//! neither yet. The Rattle core proves that no input makes it panic, overflow or recurse without end, and that no unit
//! allocates.
//!
//! ```no_run
//! # fn main() -> Result<(), kodecs_h265::ParseError> {
//! use kodecs_h265::{Parser, Unit, decode};
//!
//! # let mut stream: &[u8] = &[];
//! let mut parser = Parser::new(1 << 24);
//! let mut ctu = decode::CodingTreeUnit::new()?;
//! let mut picture = None;
//! while let Some(unit) = parser.next(&mut stream)? {
//!     let Unit::Slice { nalu, header, sps, pps } = unit else { continue };
//!     if header.first_slice_segment_in_pic_flag {
//!         picture = Some(decode::Picture::new(&sps, &pps)?);
//!     }
//!     let Some(picture) = &mut picture else { continue };
//!     let data = decode::SliceData::new(&nalu, &header)?;
//!     let mut segment = picture.segment(&data)?;
//!     while segment.read(&mut ctu)? {
//!         println!("{} coding units", ctu.coding_units().count());
//!     }
//! }
//! # Ok(())
//! # }
//! ```

use std::fmt;
use std::panic::{RefUnwindSafe, UnwindSafe};

use crate::{Nalu, ParseError, Pps, SliceHeader, Sps, api};

pub use api::{CodingUnit, Coefficient, ListMotion, Mode, Motion, Mvd, Partition, PredictionUnit, Sao, TransformUnit};

#[cfg(test)]
mod test;

/// A slice segment's header, and its NAL unit without emulation prevention.
pub struct SliceData(api::SliceData);

impl SliceData {
	/// `header` is what the parser read from `nalu`. A dependent segment's needs no
	/// [`SliceHeader::inherit`].
	pub fn new(nalu: &Nalu<'_>, header: &SliceHeader) -> Result<Self, ParseError> {
		api::SliceData::new(nalu, header.clone()).map(Self)
	}
}

/// A coding tree unit: its lists, in decoding order.
///
/// Positions are in luma samples from the top left of its coding tree block.
pub struct CodingTreeUnit(api::Ctu);

impl CodingTreeUnit {
	/// Allocates room for any unit, for [`Segment::read`] to fill again and again.
	pub fn new() -> Result<Self, ParseError> {
		api::Ctu::new().map(Self)
	}

	/// Its column in the picture, in coding tree blocks.
	pub fn column(&self) -> u32 {
		self.0.column()
	}

	/// Its row in the picture, in coding tree blocks.
	pub fn row(&self) -> u32 {
		self.0.row()
	}

	/// Its sample adaptive offset, merged from a neighbour's where the stream says so.
	pub fn sao(&self) -> Sao {
		self.0.sao()
	}

	/// Its coding units.
	pub fn coding_units(&self) -> impl Iterator<Item = CodingUnit> + '_ {
		(0..).map_while(|index| self.0.coding_unit(index))
	}

	/// The prediction units of its inter coding units.
	pub fn prediction_units(&self) -> impl Iterator<Item = PredictionUnit> + '_ {
		(0..).map_while(|index| self.0.prediction_unit(index))
	}

	/// Its transform units, those without any level included.
	pub fn transform_units(&self) -> impl Iterator<Item = TransformUnit> + '_ {
		(0..).map_while(|index| self.0.transform_unit(index))
	}

	/// The levels of its transform units that aren't 0.
	pub fn levels(&self) -> impl Iterator<Item = Coefficient> + '_ {
		(0..).map_while(|index| self.0.level(index))
	}

	/// The samples of its PCM units, scaled to 8 bits.
	pub fn samples(&self) -> &[u8] {
		self.0.samples()
	}
}

/// What the slice segments of a coded picture share.
pub struct Picture(api::Picture);

impl Picture {
	/// Starts a picture. It is [`ParseError::Unsupported`] unless [`Sps::check_decoder_scope`]
	/// and the PPS allow it.
	pub fn new(sps: &Sps, pps: &Pps) -> Result<Self, ParseError> {
		api::start_picture(sps.clone(), pps.clone()).map(Self)
	}

	/// Whether it has all its coding tree units.
	pub fn is_complete(&self) -> bool {
		self.0.is_complete()
	}

	/// Starts the next slice segment, which must start where the last one ended.
	pub fn segment<'p, 'd>(&'p mut self, data: &'d SliceData) -> Result<Segment<'p, 'd>, ParseError> {
		let segment = self.0.segment(&data.0)?;
		Ok(Segment {
			picture: &mut self.0,
			segment,
		})
	}
}

/// Reads a slice segment. A picture takes no more segments after one that fails or that isn't read to its end.
pub struct Segment<'p, 'd> {
	picture: &'p mut api::Picture,
	segment: api::Segment<'d>,
}

impl Segment<'_, '_> {
	/// Reads the next coding tree unit into `ctu`. It is `false` after the last one.
	pub fn read(&mut self, ctu: &mut CodingTreeUnit) -> Result<bool, ParseError> {
		self.picture.unit(&mut self.segment, &mut ctu.0)
	}
}

// The translated handles hold raw cells, but change only through `&mut self`, and their code never panics.
macro_rules! unwind_safe {
	($($name:ty),*) => {
		$(
			impl UnwindSafe for $name {}
			impl RefUnwindSafe for $name {}

			impl fmt::Debug for $name {
				fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
					f.debug_struct(stringify!($name)).finish_non_exhaustive()
				}
			}
		)*
	};
}

unwind_safe!(SliceData, CodingTreeUnit, Picture, Segment<'_, '_>);

impl Sps {
	/// Whether the software decoder takes this SPS's pictures: progressive 8-bit 4:2:0 of the Main
	/// profile, within the limits of their level. Everything else is [`ParseError::Unsupported`], or
	/// [`ParseError::Level`] for what a level forbids.
	pub fn check_decoder_scope(&self) -> Result<(), ParseError> {
		api::check_scope(self.clone())
	}
}
