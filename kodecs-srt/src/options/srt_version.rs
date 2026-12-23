use std::{cmp::Ordering, fmt};

/// SRT version packed as `0x00MMmmpp` (major, minor, patch).
#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) struct SrtVersion {
	/// Major version byte.
	pub(crate) major: u8,
	/// Minor version byte.
	pub(crate) minor: u8,
	/// Patch version byte.
	pub(crate) patch: u8,
}

impl SrtVersion {
	/// SRT version advertised by this implementation.
	pub(crate) const CURRENT: SrtVersion = SrtVersion {
		major: 1,
		minor: 3,
		patch: 1,
	};

	/// Parse from an u32
	pub(crate) fn parse(from: u32) -> SrtVersion {
		let [_, major, minor, patch] = from.to_be_bytes();
		SrtVersion { major, minor, patch }
	}

	/// Convert to an u32
	pub(crate) fn to_u32(self) -> u32 {
		u32::from(self.major) * 0x10000 + u32::from(self.minor) * 0x100 + u32::from(self.patch)
	}
}

impl PartialOrd for SrtVersion {
	fn partial_cmp(&self, other: &SrtVersion) -> Option<Ordering> {
		Some(self.cmp(other))
	}
}

impl Ord for SrtVersion {
	fn cmp(&self, other: &SrtVersion) -> Ordering {
		match self.major.cmp(&other.major) {
			Ordering::Equal => match self.minor.cmp(&other.minor) {
				Ordering::Equal => self.patch.cmp(&other.patch),
				o => o,
			},
			o => o,
		}
	}
}

impl fmt::Display for SrtVersion {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
	}
}

impl fmt::Debug for SrtVersion {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{self}")
	}
}

#[cfg(test)]
mod test;
