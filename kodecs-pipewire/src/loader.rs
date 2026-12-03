use crate::sys::Symbols;
use std::{
	ffi::OsStr,
	sync::{Arc, OnceLock},
};

/// Failure to open libpipewire or resolve a required symbol.
pub type LoadError = Arc<libloading::Error>;

type Table = Result<Symbols, LoadError>;
static TABLE: OnceLock<Table> = OnceLock::new();

fn load_with<'a>(slot: &'a OnceLock<Table>, path: &OsStr) -> Result<&'a Symbols, LoadError> {
	// Both callers select the libpipewire-0.3 ABI. The table owns the library for its lifetime.
	slot.get_or_init(|| unsafe { Symbols::new(path).map_err(Arc::new) })
		.as_ref()
		.map_err(Arc::clone)
}

pub(crate) fn api() -> Result<&'static Symbols, LoadError> {
	load_with(&TABLE, OsStr::new("libpipewire-0.3.so.0"))
}

/// The table behind a live PipeWire object, or a panic naming the missing [`load`] call.
pub(crate) fn loaded() -> &'static Symbols {
	match api() {
		Ok(api) => api,
		Err(e) => panic!("libpipewire-0.3 is unavailable ({e}); check kodecs_pipewire::load() first"),
	}
}

/// Probe for the runtime library and all required symbols.
///
/// Constructors that return a [`Result`] fail with [`crate::Error::Load`] when this does,
/// but infallible ones such as [`crate::properties::PropertiesBox::new`] panic, so call
/// this first.
pub fn load() -> Result<(), LoadError> {
	api().map(|_| ())
}

/// Load the library the Nix dev shell names, ahead of any soname lookup.
#[cfg(test)]
pub(crate) fn load_test() {
	let path = std::env::var_os("KODECS_LIBPIPEWIRE").expect("Linux tests require KODECS_LIBPIPEWIRE");
	load_with(&TABLE, &path).unwrap();
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn missing_library() {
		let table = OnceLock::new();
		assert!(load_with(&table, OsStr::new("/dev/null/missing-libpipewire-0.3.so.0")).is_err());
		assert!(table.get().unwrap().is_err());
	}
}
