//! Shared macroblock syntax and CAVLC parser (7.3.5).
#![forbid(unsafe_code)]

pub use crate::api::{
	Mb, MbContext as Context, MbKind as Kind, b_mb_type, b_sub_mb_type, partitions, raster, sub_partitions,
};
use crate::syntax::{BitReader, Error};

#[cfg(any(test, feature = "encode"))]
pub const MVD_MIN: i32 = i16::MIN as i32;
#[cfg(any(test, feature = "encode"))]
pub const MVD_MAX: i32 = i16::MAX as i32;

pub fn parse(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	crate::api::parse_mb(r.rattle(), ctx, mb)
}

#[cfg(test)]
mod test;
