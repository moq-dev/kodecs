#![cfg(target_os = "linux")]

use kodecs_pipewire::spa::{
	meta,
	param::{
		ParamType,
		audio::{AudioChannel, AudioFormat, AudioInfoRaw, MAX_CHANNELS},
		format::{FormatProperties as F, MediaSubtype, MediaType},
		format_utils,
		video::{VideoFlags, VideoFormat, VideoInfoRaw},
	},
	pod::{self, ChoiceValue, Object, Pod, PodBuf, Property, PropertyFlags, Value, deserialize::PodDeserializer},
	utils::{Choice, ChoiceEnum, ChoiceFlags, Id, Rectangle, SpaTypes},
};

fn encode(value: &Value) -> Vec<u8> {
	PodBuf::new(value).unwrap().as_bytes().to_vec()
}
#[test]
fn capture_format_offer() {
	let default = Rectangle {
		width: 1920,
		height: 1080,
	};
	let obj = pod::object!(
		SpaTypes::ObjectParamFormat,
		ParamType::EnumFormat,
		pod::property!(F::MediaType, Id, MediaType::Video),
		pod::property!(F::MediaSubtype, Id, MediaSubtype::Raw),
		pod::property!(F::VideoFormat, Id, VideoFormat::BGRx),
		pod::property!(
			F::VideoSize,
			Choice,
			Range,
			Rectangle,
			default,
			Rectangle { width: 1, height: 1 },
			default
		),
		Property {
			key: F::VideoModifier.as_raw(),
			flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
			value: Value::Choice(ChoiceValue::Long(Choice(
				ChoiceFlags::empty(),
				ChoiceEnum::Enum {
					default: 0,
					alternatives: vec![0, 0x0100_0000_0000_0002]
				}
			)))
		}
	);
	let value = Value::Object(obj);
	let bytes = encode(&value);
	for end in 0..bytes.len() {
		assert!(PodDeserializer::deserialize_any_from(&bytes[..end]).is_err());
	}
	let (rest, decoded) = PodDeserializer::deserialize_any_from(&bytes).unwrap();
	assert!(rest.is_empty());
	assert_eq!(decoded, value);
	let owned = PodBuf::new(&value).unwrap();
	let pod = Pod::from_bytes(owned.as_bytes()).unwrap();
	assert_eq!(pod.as_bytes(), bytes);
	assert_eq!(
		format_utils::parse_format(pod).unwrap(),
		(MediaType::Video, MediaSubtype::Raw)
	);
	let mut info = VideoInfoRaw::new();
	info.parse(pod).unwrap();
	assert_eq!(info.format(), VideoFormat::BGRx);
	assert!(info.flags().contains(VideoFlags::MODIFIER_FIXATION_REQUIRED));
}
#[test]
fn audio_positions() {
	let mut info = AudioInfoRaw::new();
	info.set_format(AudioFormat::F32LE);
	info.set_rate(48000);
	info.set_channels(2).unwrap();
	let mut full = info;
	full.set_channels(MAX_CHANNELS as u32).unwrap();
	assert_eq!(full.channels(), 64);
	// Above the limit the count stays, rather than indexing past the position array.
	let error = full.set_channels(MAX_CHANNELS as u32 + 1).unwrap_err();
	assert_eq!(error.raw_os_error(), libc::EINVAL);
	assert_eq!(full.channels(), 64);
	let mut positions = info.position();
	positions[..2].copy_from_slice(&[AudioChannel::FL, AudioChannel::FR]);
	info.set_position(positions);
	let value = Value::Object(Object {
		type_: SpaTypes::ObjectParamFormat.as_raw(),
		id: ParamType::EnumFormat.as_raw(),
		properties: info.into(),
	});
	let bytes = encode(&value);
	// Native words emitted by spa_format_audio_raw_build in PipeWire 1.6.11.
	let reference: [u32; 42] = [
		160, 15, 262147, 3, 1, 0, 4, 3, 1, 0, 2, 0, 4, 3, 1, 0, 65537, 0, 4, 3, 283, 0, 65539, 0, 4, 4, 48000, 0,
		65540, 0, 4, 4, 2, 0, 65541, 0, 16, 13, 4, 3, 3, 4,
	];
	assert_eq!(
		bytes,
		reference.into_iter().flat_map(u32::to_ne_bytes).collect::<Vec<_>>()
	);
	let mut parsed = AudioInfoRaw::new();
	parsed.parse(&PodBuf::from_bytes(&bytes).unwrap()).unwrap();
	assert_eq!(parsed, info);
	assert_eq!(PodDeserializer::deserialize_any_from(&bytes).unwrap().1, value);

	// SPA format intersection can wrap the existing position array in a fixed choice.
	let mut filtered = reference.to_vec();
	filtered[0] += 16;
	filtered.splice(36..36, [32, SpaTypes::Choice.as_raw(), 0, 0]);
	let bytes: Vec<_> = filtered.into_iter().flat_map(u32::to_ne_bytes).collect();
	let mut parsed = AudioInfoRaw::new();
	parsed.parse(&PodBuf::from_bytes(&bytes).unwrap()).unwrap();
	assert_eq!(parsed, info);
}
#[test]
fn frame_padding_and_array_bounds() {
	for n in 0..16 {
		let bytes = encode(&Value::Bytes(vec![0xff; n]));
		assert_eq!(bytes.len(), 8 + n.next_multiple_of(8));
		assert!(bytes[8 + n..].iter().all(|&b| b == 0));
		let mut pair = bytes.clone();
		pair.extend(&bytes);
		assert_eq!(PodDeserializer::deserialize_any_from(&pair).unwrap().0, bytes);
		// An owned frame is the first one, whatever the alignment it came from.
		pair.insert(0, 0);
		let owned = PodBuf::from_bytes(&pair[1..]).unwrap();
		assert_eq!(owned.as_bytes(), bytes);
		assert_eq!((*owned).to_owned().as_bytes(), bytes);
		assert!(Pod::from_bytes(owned.as_bytes()).is_some());
		assert!(PodBuf::from_bytes(&bytes[..bytes.len() - 1]).is_none());
	}
	let mut bytes = encode(&Value::Choice(ChoiceValue::Id(Choice(
		ChoiceFlags::empty(),
		ChoiceEnum::None(Id(7)),
	))));
	bytes[16..20].fill(0);
	assert!(PodDeserializer::deserialize_any_from(&bytes).is_err());
}
#[test]
fn inline_cursor_and_crop() {
	fn words(words: &[u32]) -> Vec<u8> {
		words.iter().flat_map(|w| w.to_ne_bytes()).collect()
	}
	let mut bytes = words(&[1, 0, 25, 50, 1, 2, 28, VideoFormat::RGBA.as_raw(), 1, 1, 4, 20]);
	bytes.extend([12, 34, 56, 255]);
	let cursor = meta::MetaCursor::from_bytes(&bytes).unwrap();
	assert_eq!(cursor.header.position.x, 25);
	assert_eq!(cursor.bitmap().unwrap().1, [12, 34, 56, 255]);
	bytes.pop();
	assert!(meta::MetaCursor::from_bytes(&bytes).unwrap().bitmap().is_none());
	let crop = words(&[12, 24, 640, 480, 0, 0, 0, 0]);
	let regions: Vec<_> = meta::video_damage(&crop).collect();
	assert_eq!(regions.len(), 1);
	assert_eq!(regions[0].region.size.width, 640);
}

#[test]
fn typed_errors_and_atomic_format_updates() {
	let words = |w: &[u32]| w.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<_>>();
	let format = SpaTypes::ObjectParamFormat.as_raw();
	let rate = F::AudioRate.as_raw();
	let channels = F::AudioChannels.as_raw();
	// A valid rate followed by an invalid channel count. An error must not commit the rate.
	let bytes = words(&[56, 15, format, 3, rate, 0, 4, 4, 48000, 0, channels, 0, 4, 4, 65, 0]);
	let mut audio = AudioInfoRaw::new();
	audio.set_rate(8000);
	let before = audio;
	let pod = PodBuf::from_bytes(&bytes).unwrap();
	assert_eq!(audio.parse(&pod).unwrap_err().raw_os_error(), libc::EINVAL);
	assert_eq!(audio, before);

	// A malformed fixed choice, with a partial trailing element after its default.
	let bytes = words(&[48, 15, format, 3, rate, 0, 21, 19, 0, 0, 4, 4, 48000, 0]);
	let pod = PodBuf::from_bytes(&bytes).unwrap();
	assert_eq!(audio.parse(&pod).unwrap_err().raw_os_error(), libc::EINVAL);
	assert_eq!(audio, before);
	assert_eq!(
		PodDeserializer::deserialize_any_from(&bytes).unwrap_err().kind(),
		std::io::ErrorKind::InvalidData
	);

	// Framing a nested object never decodes it. Other properties are still readable.
	let nested = words(&[56, 15, format, 3, 123, 0, 8, 15, format, 3, rate, 0, 4, 4, 48000, 0]);
	let pod = PodBuf::from_bytes(&nested).unwrap();
	let object = pod.as_object().unwrap();
	assert!(object.find_prop(Id(123)).unwrap().value().is_err());
	assert_eq!(object.find_prop(Id(rate)).unwrap().value().unwrap(), Value::Int(48000));
	audio.parse(&pod).unwrap();
	assert_eq!(audio.rate(), 48000);
	assert!(PodDeserializer::deserialize_any_from(&nested).is_err());

	// The owned decoder accepts any address. A borrowed pod must be aligned.
	let mut shifted = [0; 80];
	let start = shifted.as_ptr().align_offset(8) + 1;
	shifted[start..start + bytes.len()].copy_from_slice(&bytes);
	assert!(Pod::from_bytes(&shifted[start..]).is_none());
	assert!(PodBuf::from_bytes(&shifted[start..]).is_some());
}

#[test]
fn cursor_sizes_do_not_wrap() {
	for (stride, height, expected) in [(-4i32, 2, Some(8)), (i32::MIN, 2, None), (4, u32::MAX, None)] {
		let bytes: Vec<_> = [1, 0, 0, 0, 0, 0, 28, 1, 1, height, stride as u32, 20, 0, 0]
			.into_iter()
			.flat_map(u32::to_ne_bytes)
			.collect();
		let cursor = meta::MetaCursor::from_bytes(&bytes).unwrap();
		assert_eq!(cursor.bitmap().map(|(_, bitmap)| bitmap.len()), expected);
	}
}
