#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../leaks.rs"]
mod leaks;

fuzz_target!(|data: &[u8]| {
	kodecs_nvenc::fuzz::nvenc_session(data);
});
