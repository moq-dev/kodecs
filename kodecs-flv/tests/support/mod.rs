//! The fuzz targets' bodies, which the stable replay and the nightly shims both run. Each returns
//! whether it accepted the whole input.
use kodecs_flv::{AudioMessage, Error, Header, Script, Tag, TagBody, VideoMessage};

pub fn flv_demux(data: &[u8]) -> bool {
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
				return false;
			}
			assert!(!encoded.is_empty());
			offset = end - cursor.len();
			assert_eq!(encoded, &original[..original.len() - cursor.len()]);
		}
	}
	!file_header && offset == data.len()
}

pub fn flv_media(data: &[u8]) -> bool {
	let audio = AudioMessage::parse(data);
	if let Ok(audio) = &audio {
		assert_eq!(audio.encode().expect("a parsed audio body must encode"), data);
	}
	let video = VideoMessage::parse(data);
	if let Ok(video) = &video {
		assert_eq!(video.encode().expect("a parsed video body must encode"), data);
	}
	audio.is_ok() || video.is_ok()
}

pub fn flv_script(data: &[u8]) -> bool {
	let Ok(script) = Script::parse(data) else {
		return false;
	};
	assert_eq!(script.encode().expect("a parsed script must encode"), data);
	true
}
