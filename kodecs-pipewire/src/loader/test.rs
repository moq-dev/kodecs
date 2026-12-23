//! These tests use their own slot, never `SELECTION`, so no test depends on the order tests run in.
use super::*;

fn real_path() -> OsString {
	std::env::var_os("KODECS_LIBPIPEWIRE").expect("Linux tests require KODECS_LIBPIPEWIRE")
}

/// The message of a failed load; `Library` is not `Debug`, so `unwrap_err` cannot.
fn failure(result: Result<&Library, LoadError>) -> String {
	match result {
		Ok(_) => panic!("the load must fail"),
		Err(error) => error.to_string(),
	}
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn failed_selection_is_cached() {
	let slot = OnceLock::new();
	let missing = OsStr::new("/dev/null/missing-libpipewire-0.3.so.0");
	let error = failure(load_with(&slot, missing));
	assert!(
		error.starts_with("libpipewire-0.3 unavailable (dlopen failed: "),
		"{error}"
	);
	assert!(error.contains("missing-libpipewire-0.3.so.0"), "{error}");
	// A working path cannot replace a failed first selection, nor can the implicit default.
	let conflict = failure(load_with(&slot, &real_path()));
	assert!(conflict.contains("already selected"), "{conflict}");
	assert_eq!(failure(current(&slot)), error);
	// The same path repeats its cached result.
	assert_eq!(failure(load_with(&slot, missing)), error);
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn conflicting_path_is_rejected() {
	let slot = OnceLock::new();
	let path = real_path();
	let first = load_with(&slot, &path).unwrap_or_else(|error| panic!("{error}"));
	// The later implicit load keeps the explicit selection instead of opening the default soname.
	assert!(current(&slot).is_ok_and(|library| std::ptr::eq(library, first)));
	assert!(load_with(&slot, &path).is_ok_and(|library| std::ptr::eq(library, first)));
	let error = failure(load_with(&slot, OsStr::new("/dev/null/other-libpipewire-0.3.so.0")));
	assert!(error.contains("already selected"), "{error}");
	assert!(error.contains("other-libpipewire-0.3.so.0"), "{error}");
}

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn implicit_load_selects_the_default() {
	let slot = OnceLock::new();
	let _ = current(&slot);
	// An absolute path never equals the default soname, so it conflicts whatever the default did.
	let error = failure(load_with(&slot, &real_path()));
	assert!(error.contains("already selected \"libpipewire-0.3.so.0\""), "{error}");
}
