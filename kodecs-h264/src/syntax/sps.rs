//! Sequence parameter sets, VUI, and level limits backed by native Rattle.

pub use crate::api::Sps;

/// The largest `MaxFS`, in macroblocks, of any level (6 to 6.2).
#[cfg(feature = "encode")]
pub const MAX_FS: u32 = 139264;
