#![no_main]

use kodecs_h264_reference::h265_decode;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	h265_decode::differential(data);
});
