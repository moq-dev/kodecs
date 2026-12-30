//! Shared macroblock syntax and CAVLC parser (7.3.5).
#![forbid(unsafe_code)]

pub use crate::api::raster;
#[cfg(feature = "encode")]
pub use crate::api::{Mb, MbContext as Context, MbKind as Kind};
#[cfg(all(test, feature = "encode"))]
use crate::syntax::{BitReader, Error};

pub const MVD_MIN: i32 = i16::MIN as i32;
pub const MVD_MAX: i32 = i16::MAX as i32;

#[cfg(all(test, feature = "encode"))]
pub fn parse(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	crate::api::parse_mb(r.rattle(), ctx, mb)
}

#[cfg(test)]
mod test;
