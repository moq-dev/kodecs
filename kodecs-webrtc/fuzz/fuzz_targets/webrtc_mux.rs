#![no_main]
#![forbid(unsafe_code)]
use libfuzzer_sys::fuzz_target;

#[path = "../../tests/support/mod.rs"]
pub mod support;

fuzz_target!(|data: &[u8]| {
    support::agent::webrtc_mux(data);
});
