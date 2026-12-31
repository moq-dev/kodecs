#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	kodecs_alsa::fuzz::alsa_pcm(data);
});
