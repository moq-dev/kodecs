//! The slice data of H.265 Main pictures: their coding tree units, parsed (7.3.8, 9.3).
//!
//! A `Picture` takes the slice segments of a coded picture in decoding order, without any missing, and each `Segment` reads
//! its coding tree units into a `CodingTreeUnit`. `Inter` predicts the inter coding units of each into a `Frame`, from
//! those that a `Dpb` gives for its `References`. A `Reconstruction` adds the residuals and the intra
//! coding units, and a `Filter` deblocks the whole picture and adds its sample adaptive offsets.
//! The Rattle core proves that no input makes it panic, overflow or recurse without end, and that no unit allocates.
//!
//! [`Decoder`] and its supporting types are re-exported at the crate root. Internal kernels stay
//! private to the crate (exposed only through the `internals` feature for workspace tests and
//! `examples/parity`).

#[cfg(any(test, fuzzing, feature = "internals"))]
use crate::ScalingLists;
#[cfg(any(test, fuzzing))]
use crate::{Nalu, Pps, SliceHeader};
use crate::{ParseError, Sps, api};

#[cfg(any(test, fuzzing))]
pub(crate) use api::CodingUnit;
#[cfg(any(test, fuzzing, feature = "internals"))]
pub use api::{Coefficient, Kind, deblock_chroma_strip, deblock_limits, deblock_luma_strip, sao_samples};
#[cfg(test)]
pub(crate) use api::{ListMotion, Motion, Mvd, Partition, chroma_qp};
#[cfg(any(test, fuzzing))]
pub(crate) use api::{Mode, PredictionUnit, Sao, TransformUnit};
pub use decoder::{AccessUnit, DecodeError, DecodedPicture, Decoder, PlaneRef, Yuv420};
#[cfg(any(test, fuzzing))]
pub(crate) use inter::{Frame, Inter, References};

mod decoder;
#[cfg(any(test, fuzzing))]
mod inter;
#[cfg(any(test, fuzzing, feature = "internals"))]
pub(crate) mod mc;
#[cfg(any(test, fuzzing))]
pub(crate) mod scalar;
#[cfg(test)]
mod test;

/// A slice segment's header, and its NAL unit without emulation prevention.
#[cfg(any(test, fuzzing))]
pub(crate) struct SliceData(api::SliceData);

#[cfg(any(test, fuzzing))]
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
#[cfg(any(test, fuzzing))]
pub(crate) struct CodingTreeUnit(api::Ctu);

#[cfg(any(test, fuzzing))]
impl CodingTreeUnit {
	/// Allocates room for any unit, for [`Segment::read`] to fill again and again.
	pub fn new() -> Result<Self, ParseError> {
		api::Ctu::new().map(Self)
	}

	/// Its column in the picture, in coding tree blocks.
	#[cfg(any(test, fuzzing))]
	pub fn column(&self) -> u32 {
		self.0.column()
	}

	/// Its row in the picture, in coding tree blocks.
	#[cfg(any(test, fuzzing))]
	pub fn row(&self) -> u32 {
		self.0.row()
	}

	/// Its sample adaptive offset, merged from a neighbour's where the stream says so.
	#[cfg(any(test, fuzzing))]
	pub fn sao(&self) -> Sao {
		self.0.sao()
	}

	/// Its coding units.
	pub fn coding_units(&self) -> impl Iterator<Item = CodingUnit> + '_ {
		(0..).map_while(|index| self.0.coding_unit(index))
	}

	/// The prediction units of its inter coding units.
	#[cfg(any(test, fuzzing))]
	pub fn prediction_units(&self) -> impl Iterator<Item = PredictionUnit> + '_ {
		(0..).map_while(|index| self.0.prediction_unit(index))
	}

	/// Its transform units, those without any level included.
	#[cfg(any(test, fuzzing))]
	pub fn transform_units(&self) -> impl Iterator<Item = TransformUnit> + '_ {
		(0..).map_while(|index| self.0.transform_unit(index))
	}

	/// The levels of its transform units that aren't 0.
	#[cfg(any(test, fuzzing))]
	pub fn levels(&self) -> impl Iterator<Item = Coefficient> + '_ {
		(0..).map_while(|index| self.0.level(index))
	}

	/// The samples of its PCM units, scaled to 8 bits.
	#[cfg(any(test, fuzzing))]
	pub fn samples(&self) -> &[u8] {
		self.0.samples()
	}
}

/// What the slice segments of a coded picture share.
#[cfg(any(test, fuzzing))]
pub(crate) struct Picture(api::Picture);

#[cfg(any(test, fuzzing))]
impl Picture {
	/// Starts a picture. It is [`ParseError::Unsupported`] unless [`Sps::check_decoder_scope`]
	/// and the PPS allow it.
	pub fn new(sps: &Sps, pps: &Pps) -> Result<Self, ParseError> {
		api::start_picture(sps.clone(), pps.clone()).map(Self)
	}

	/// Whether it has all its coding tree units.
	#[cfg(test)]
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
#[cfg(any(test, fuzzing))]
pub(crate) struct Segment<'p, 'd> {
	picture: &'p mut api::Picture,
	segment: api::Segment<'d>,
}

#[cfg(any(test, fuzzing))]
impl Segment<'_, '_> {
	/// Reads the next coding tree unit into `ctu`. It is `false` after the last one.
	pub fn read(&mut self, ctu: &mut CodingTreeUnit) -> Result<bool, ParseError> {
		self.picture.unit(&mut self.segment, &mut ctu.0)
	}
}

/// Completes the samples of a picture's coding tree units, before the loop filters.
#[cfg(any(test, fuzzing))]
pub(crate) struct Reconstruction(api::Reconstruction);

#[cfg(any(test, fuzzing))]
impl Reconstruction {
	/// Starts a picture that [`Picture::new`] takes.
	pub fn new(sps: &Sps, pps: &Pps) -> Result<Self, ParseError> {
		api::start_reconstruction(sps.clone(), pps.clone()).map(Self)
	}

	/// Adds the samples of the unit that a [`Segment`] of the same picture read last to `frame`, where [`Inter::predict`] already
	/// predicted its inter coding units. After an error it has only some of them.
	pub fn unit(&mut self, unit: &CodingTreeUnit, frame: &mut Frame) -> Result<(), ParseError> {
		self.0.unit(&unit.0, &mut frame.0)
	}
}

/// The in-loop filters of a picture (8.7).
#[cfg(any(test, fuzzing))]
pub(crate) struct Filter(api::Filter);

#[cfg(any(test, fuzzing))]
impl Filter {
	/// Starts a picture.
	pub fn new(picture: &Picture) -> Result<Self, ParseError> {
		api::filter(&picture.0).map(Self)
	}

	/// Takes what the filters need of the unit that a [`Segment`] of the same picture read last, after `inter` predicted it from its
	/// slice's `references`.
	pub fn unit(&mut self, references: &References, inter: &Inter, unit: &CodingTreeUnit) -> Result<(), ParseError> {
		self.0.unit(references.slice(), &inter.0, &unit.0)
	}

	/// Filters the picture, once it has all its units.
	pub fn apply(&mut self, frame: &mut Frame) -> Result<(), ParseError> {
		self.0.apply(&mut frame.0)
	}
}

/// How many samples a [`predict`] line has room for.
#[cfg(any(test, fuzzing, feature = "internals"))]
pub const LINE: usize = 136;

/// Predicts a block of `2^log2_size` samples, which the first row of `samples` starts (8.4.4.2).
///
/// `line` has the block's neighbours: with `n` the block's size, the `2 * n` to its left from the bottom, the corner, and
/// the `2 * n` above from the left. Bit `i` of `available` is that of the next 4 of those, or of the corner alone. The
/// others can be anything. It is `false` for what no block has, and then changes nothing.
#[cfg(any(test, fuzzing, feature = "internals"))]
#[expect(clippy::too_many_arguments, reason = "what the specification's process takes")]
pub fn predict(
	samples: &mut [u8],
	stride: usize,
	line: &[u8; LINE],
	available: u64,
	log2_size: u32,
	mode: u8,
	luma: bool,
	strong: bool,
) -> bool {
	api::predict(samples, stride, line, available, log2_size, mode, luma, strong)
}

/// `ScalingFactor` of each size and matrix (7.4.5).
#[cfg(any(test, fuzzing, feature = "internals"))]
pub struct Factors(api::Factors);

#[cfg(any(test, fuzzing, feature = "internals"))]
impl Factors {
	/// Those of a picture's lists.
	pub fn new(lists: &ScalingLists) -> Self {
		Self(api::Factors::new(*lists))
	}

	/// That of the coefficient at [`Coefficient::at`]. `matrix` is the component, plus 3 for an inter unit.
	pub fn at(&self, log2_size: u32, matrix: usize, at: u16) -> u8 {
		self.0.at(log2_size, matrix, at)
	}
}

/// The residual of one transform block after another (8.6.2).
#[cfg(any(test, fuzzing, feature = "internals"))]
pub struct Residual(api::Block);

#[cfg(any(test, fuzzing, feature = "internals"))]
impl Residual {
	/// One without a block.
	pub fn new() -> Self {
		Self(api::Block::new())
	}

	/// Starts a block of `2^log2_size` samples, from 4 to 32, without coefficients.
	pub fn start(&mut self, log2_size: u32) {
		self.0.start(log2_size);
	}

	/// Sets a coefficient, or a residual of [`Kind::Bypass`], at [`Coefficient::at`].
	pub fn set(&mut self, at: u16, value: i16) {
		self.0.set(at, value);
	}

	/// Scales and places a slice of levels with loop-invariant QP scaling.
	pub fn fill(&mut self, levels: &[Coefficient], factors: Option<&Factors>, matrix: usize, qp: u8, bypass: bool) {
		self.0
			.fill(levels, factors.map(|factors| &factors.0), matrix, qp, bypass);
	}

	/// Makes the residual of the coefficients (8.6.4).
	pub fn invert(&mut self, kind: Kind) {
		self.0.invert(kind);
	}

	/// Adds the residual to the prediction, which the first row of `samples` starts. It is `false` if they don't have the
	/// block, and then changes nothing.
	pub fn add(&self, samples: &mut [u8], stride: usize) -> bool {
		self.0.add(samples, stride)
	}
}

#[cfg(any(test, fuzzing, feature = "internals"))]
impl Default for Residual {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(any(test, fuzzing, feature = "internals"))]
macro_rules! opaque_debug {
	($($name:ty),*) => {
		$(
			impl std::fmt::Debug for $name {
				fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
					f.debug_struct(stringify!($name)).finish_non_exhaustive()
				}
			}
		)*
	};
}

#[cfg(any(test, fuzzing))]
opaque_debug!(
	SliceData,
	CodingTreeUnit,
	Picture,
	Segment<'_, '_>,
	Reconstruction,
	Filter,
	Frame,
	References,
	Inter
);

#[cfg(any(test, fuzzing, feature = "internals"))]
opaque_debug!(Factors, Residual);

impl Sps {
	/// Whether [`Decoder`] accepts this SPS's pictures: progressive 8-bit 4:2:0 of the Main
	/// profile, within the limits of their level (up to level 6.2). Everything else is
	/// [`ParseError::Unsupported`], or [`ParseError::Level`] for what a level forbids.
	///
	/// ```
	/// use kodecs_h265::{Sps, Units};
	///
	/// let bytes = std::fs::read("tests/data/main_64x64_bframes_10f.h265")?;
	/// let mut units = Units::new(&bytes);
	/// while let Some(nalu) = units.next(bytes.len())? {
	///     if nalu.kind() == 33 {
	///         let sps = Sps::parse(&nalu)?;
	///         sps.check_decoder_scope()?;
	///         break;
	///     }
	/// }
	/// # Ok::<(), Box<dyn std::error::Error>>(())
	/// ```
	#[cfg_attr(docsrs, doc(cfg(feature = "decode")))]
	pub fn check_decoder_scope(&self) -> Result<(), ParseError> {
		api::check_scope(self.clone())
	}
}
