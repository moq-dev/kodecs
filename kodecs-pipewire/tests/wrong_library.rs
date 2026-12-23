#![cfg(target_os = "linux")]
//! Alone in its process, which keeps the first library it selects.

use kodecs_pipewire::{Error, main_loop::MainLoopRc};

#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn wrong_library_fails_every_constructor() {
	let path = std::env::var_os("KODECS_LIBASOUND").expect("Linux tests require KODECS_LIBASOUND");
	// SAFETY: a trusted library, which holds none of the required symbols, so none is ever called.
	let error = unsafe { kodecs_pipewire::load_from(path) }.unwrap_err().to_string();
	assert!(error.contains("undefined symbol: pw_"), "{error}");
	assert_eq!(kodecs_pipewire::load().unwrap_err().to_string(), error);
	kodecs_pipewire::init();
	assert!(matches!(MainLoopRc::new(None), Err(Error::Load(e)) if e.to_string() == error));
}
