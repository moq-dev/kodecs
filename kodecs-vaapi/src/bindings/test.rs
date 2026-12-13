use std::sync::OnceLock;

use super::*;
use crate::VaError;

#[test]
fn a_missing_library_names_itself() {
	let message = load_with(&OnceLock::new(), "/dev/null/missing-libva-drm.so.2")
		.err()
		.expect("a missing library must fail to load")
		.to_string();
	assert!(message.starts_with("dlopen failed: "), "{message}");
	assert!(message.contains("missing-libva-drm.so.2"), "{message}");
}

/// A library lacking a symbol the crate calls fails to load, rather than when the symbol is first called.
#[test]
fn a_missing_symbol_fails_the_load() {
	// The C library is in every process and exports none of libva's symbols.
	let message = load_with(&OnceLock::new(), "libc.so.6")
		.err()
		.expect("a library without libva's symbols must fail to load")
		.to_string();
	assert!(message.starts_with("dlsym failed: "), "{message}");
	assert!(message.contains("vaErrorStr"), "{message}");
}

/// No test outside the hardware ones loads libva, and `just vaapi` runs only those.
#[test]
fn an_error_without_libva_formats_its_status() {
	assert!(loaded().is_none(), "libva loaded in an offline test");
	assert_eq!(
		VaError::status(VA_STATUS_ERROR_INVALID_PARAMETER).to_string(),
		"VA-API status 0x12"
	);
}
