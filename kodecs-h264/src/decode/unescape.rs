//! Incremental emulation prevention removal (7.4.1).
#![forbid(unsafe_code)]

pub use crate::api::Unescaper;

impl Default for Unescaper {
	fn default() -> Self {
		Self::new()
	}
}

#[cfg(test)]
mod test;
