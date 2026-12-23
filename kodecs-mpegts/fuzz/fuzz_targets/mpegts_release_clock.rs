#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../../tests/counting/mod.rs"]
mod counting;

fuzz_target!(|data: &[u8]| {
	kodecs_mpegts::fuzz::release_clock(data);
});
