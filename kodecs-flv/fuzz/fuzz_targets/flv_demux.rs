#![no_main]

use kodecs_flv::{Error, Header, Tag, TagBody};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
	let mut offset = 0;
	let mut file_header = true;
	let mut encoded = Vec::new();
	// Vary the visible prefix without copying the unread bytes.
	let stride = 1 + usize::from(data.last().copied().unwrap_or(0));
	for end in (0..data.len()).step_by(stride).chain([data.len()]) {
		while offset < end {
			let original = &data[offset..end];
			let mut cursor = original;
			encoded.clear();
			let result = if file_header {
				Header::read(&mut cursor).map(|header| {
					header.write(&mut encoded).unwrap();
					file_header = false;
				})
			} else {
				Tag::read(&mut cursor).map(|tag| {
					tag.write(&mut encoded).unwrap();
					if let Ok(body) = tag.parse_body() {
						let bytes = match body {
							TagBody::Audio(audio) => audio.encode(),
							TagBody::Video(video) => video.encode(),
							TagBody::Script(script) => script.encode(),
						};
						assert_eq!(bytes.unwrap(), tag.body);
					}
				})
			};
			if let Err(error) = result {
				assert_eq!(cursor, original);
				if error == Error::Short {
					break;
				}
				return;
			}
			assert!(!encoded.is_empty());
			offset = end - cursor.len();
			assert_eq!(encoded, &original[..original.len() - cursor.len()]);
		}
	}
});
