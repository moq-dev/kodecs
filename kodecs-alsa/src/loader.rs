use crate::alsa::Symbols;
use std::{
	ffi::OsStr,
	sync::{Arc, OnceLock},
};

/// Failure to open libasound or resolve a required symbol.
pub type LoadError = Arc<libloading::Error>;

type Table = std::result::Result<Symbols, LoadError>;
static TABLE: OnceLock<Table> = OnceLock::new();

fn load_with<'a>(slot: &'a OnceLock<Table>, path: &OsStr) -> Result<&'a Symbols, LoadError> {
	// Both callers select the ALSA ABI. The table owns the library for its lifetime.
	slot.get_or_init(|| unsafe { Symbols::new(path).map_err(Arc::new) })
		.as_ref()
		.map_err(Arc::clone)
}

pub(crate) fn api() -> Result<&'static Symbols, LoadError> {
	load_with(&TABLE, OsStr::new("libasound.so.2"))
}

pub(crate) fn loaded() -> &'static Symbols {
	api().expect("an ALSA handle owns a previously loaded library")
}

/// Probe for the runtime library and all required symbols.
pub fn load() -> Result<(), LoadError> {
	api().map(|_| ())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn missing_library() {
		let table = OnceLock::new();
		assert!(load_with(&table, OsStr::new("/dev/null/missing-libasound.so.2")).is_err());
	}

	#[test]
	fn null_pcm() {
		let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
		load_with(&TABLE, &path).unwrap();
		crate::pcm::test_null();
	}
}
