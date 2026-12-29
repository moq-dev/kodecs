//! Sequence parameter sets, VUI, and level limits backed by native Rattle.

#[cfg(feature = "decode")]
use crate::api::Level;
pub use crate::api::Sps;

/// The largest `MaxFS`, in macroblocks, of any level (6 to 6.2).
#[cfg(all(feature = "decode", not(verus_keep_ghost)))]
pub const MAX_FS: u32 = 139264;

#[cfg(verus_keep_ghost)]
use vstd::prelude::verus;

#[cfg(all(feature = "decode", verus_keep_ghost))]
verus! {
	/// The largest `MaxFS`, in macroblocks, of any level (6 to 6.2).
	pub const MAX_FS: u32 = 139264;
}

#[cfg(feature = "decode")]
pub(crate) fn level_order(level: Level) -> u16 {
	level.order()
}
