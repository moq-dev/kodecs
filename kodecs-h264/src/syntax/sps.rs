//! Sequence parameter sets, VUI, and level limits backed by native Rattle.

pub use crate::api::{Crop, Hrd, Level, Limits, PicOrderCnt, Profile, Sps, Vui};

use super::bits::{Error, escape};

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

/// Whether the profile carries the profile-dependent chroma format syntax.
pub(super) fn chroma_format_present(profile: Profile) -> bool {
	!matches!(
		profile,
		Profile::Baseline | Profile::Main | Profile::Extended | Profile::Unknown(_)
	)
}

pub(crate) fn level_order(level: Level) -> u16 {
	level.order()
}

/// Parses an SPS from an RBSP produced by the writer.
impl Sps {
	pub(super) fn from_rbsp(rbsp: &[u8]) -> Result<Self, Error> {
		let mut nal = Vec::with_capacity(rbsp.len() + 1);
		nal.push(0x67);
		escape(rbsp, &mut nal);
		Self::parse(&nal, nal.len())
	}
}
