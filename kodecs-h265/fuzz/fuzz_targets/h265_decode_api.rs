#![no_main]

use kodecs_h265::fuzz::decode_api;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	decode_api(data);
});
