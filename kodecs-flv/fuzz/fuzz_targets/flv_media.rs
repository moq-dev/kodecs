#![no_main]

use kodecs_flv::{AudioMessage, VideoMessage};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	if let Ok(audio) = AudioMessage::parse(data) {
		assert_eq!(audio.encode().expect("a parsed audio body must encode"), data);
	}
	if let Ok(video) = VideoMessage::parse(data) {
		assert_eq!(video.encode().expect("a parsed video body must encode"), data);
	}
});
