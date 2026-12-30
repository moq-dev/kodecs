//! H.264 syntax: NAL units, parameter sets, and slice headers.

mod bits;
mod nal;
mod parser;
// Verus does not link the generated Rattle these wrap, which Rattle proves instead.
#[cfg(not(verus_keep_ghost))]
mod poc;
mod pps;
mod slice;
mod sps;
#[cfg(not(verus_keep_ghost))]
pub(crate) mod write;

pub use crate::api::{
	AspectRatio, Colour, Cpb, Crop, Hrd, Level, Limits, Marking, Matrix, Mmco, Modification, PicOrderCnt, Pps, Profile,
	Restriction, SliceHeader, SliceType, Sps, SpsMetadata, Timing, VideoSignal, Vui, Weight, WeightTable,
};
pub use bits::{BitReader, Error, escape, unescape, unescape_prefix};
pub use nal::{Nalu, NaluHeader, NaluType, split_annex_b};
pub use parser::{Parser, Unit};
#[cfg(not(verus_keep_ghost))]
pub use poc::{PictureId, PocOutput, PocTracker, PocUpdate, au_boundary};
#[cfg(feature = "encode")]
pub(crate) use sps::MAX_FS;
#[cfg(any(feature = "decode", feature = "encode"))]
pub(crate) use sps::level_order;
#[cfg(not(verus_keep_ghost))]
pub use write::{PpsBuilder, SliceHeaderBuilder, SpsBuilder};
