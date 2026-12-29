//! H.264 syntax: NAL units, parameter sets, and slice headers.

mod bits;
mod nal;
mod parser;
mod poc;
mod pps;
mod scaling;
mod slice;
mod sps;
// The writer is checked by reading back what it writes, not proven.
#[cfg(not(verus_keep_ghost))]
pub(crate) mod write;

pub use crate::api::{
	AspectRatio, Colour, Cpb, Crop, Hrd, Level, Limits, Marking, Matrix, Mmco, Modification, PicOrderCnt, Pps, Profile,
	Restriction, SliceHeader, SliceType, Sps, SpsMetadata, Timing, VideoSignal, Vui, Weight, WeightTable,
};
#[cfg(feature = "decode")]
pub(crate) use bits::next_zero;
pub use bits::{BitReader, Error, escape, unescape, unescape_prefix};
pub use nal::{Nalu, NaluHeader, NaluType, split_annex_b};
pub use parser::{Parser, Unit};
pub use poc::{PictureId, PocOutput, PocTracker, PocUpdate, au_boundary};
#[cfg(feature = "decode")]
pub(crate) use sps::{MAX_FS, level_order};
#[cfg(not(verus_keep_ghost))]
pub use write::{PpsBuilder, SliceHeaderBuilder, SpsBuilder};
