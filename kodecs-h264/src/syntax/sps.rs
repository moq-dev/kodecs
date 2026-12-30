//! Sequence parameter sets, VUI, and level limits backed by native Rattle.

#[cfg(feature = "decode")]
use crate::api::Level;
pub use crate::api::Sps;

/// The largest `MaxFS`, in macroblocks, of any level (6 to 6.2).
#[cfg(feature = "encode")]
pub const MAX_FS: u32 = 139264;

#[cfg(feature = "decode")]
pub(crate) fn level_order(level: Level) -> u16 {
	level.order()
}
