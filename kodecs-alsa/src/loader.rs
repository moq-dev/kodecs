use crate::alsa::Symbols;
use std::{ffi::OsStr, sync::OnceLock};

/// Failure to open libasound or resolve a required symbol.
#[derive(Debug, Clone, thiserror::Error)]
#[error("libasound unavailable ({reason})")]
pub struct LoadError {
	reason: String,
}

type Table = std::result::Result<Symbols, LoadError>;
static TABLE: OnceLock<Table> = OnceLock::new();

fn load_with<'a>(slot: &'a OnceLock<Table>, path: &OsStr) -> Result<&'a Symbols, LoadError> {
	// Both callers select the ALSA ABI. The table owns the library for its lifetime.
	slot.get_or_init(|| {
		unsafe { Symbols::new(path) }.map_err(|error| {
			// libloading's Display says only "dlopen failed"; the loader message is its source.
			let reason = match std::error::Error::source(&error) {
				Some(source) => format!("{error}: {source}"),
				None => error.to_string(),
			};
			LoadError { reason }
		})
	})
	.as_ref()
	.map_err(Clone::clone)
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
		let Err(error) = load_with(&table, OsStr::new("/dev/null/missing-libasound.so.2")) else {
			panic!("a missing library must fail to load");
		};
		let message = error.to_string();
		assert!(
			message.starts_with("libasound unavailable (dlopen failed: "),
			"{message}"
		);
		assert!(message.contains("missing-libasound.so.2"), "{message}");
	}

	#[test]
	fn null_pcm() {
		let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
		load_with(&TABLE, &path).unwrap();
		crate::pcm::test_null();
	}
}
