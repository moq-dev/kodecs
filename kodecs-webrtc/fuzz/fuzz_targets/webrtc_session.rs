#![no_main]
#![forbid(unsafe_code)]
use libfuzzer_sys::fuzz_target;

#[path = "../../tests/support/mod.rs"]
pub mod support;

#[path = "../../tests/support/session.rs"]
pub mod session;

fuzz_target!(|data: &[u8]| {
    session::webrtc_session(data);
});
