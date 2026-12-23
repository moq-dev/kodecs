#![cfg(target_os = "linux")]

use kodecs_pipewire::spa::{
	self, meta,
	param::{
		ParamType,
		audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
		format::{FormatProperties as F, MediaSubtype, MediaType},
		format_utils,
		video::{VideoFlags, VideoFormat, VideoInfoRaw},
	},
	pod::{self, ChoiceValue, Object, Pod, PodBuf, Property, PropertyFlags, Value, deserialize::PodDeserializer},
	sys,
	utils::{Choice, ChoiceEnum, ChoiceFlags, Id, Rectangle, SpaTypes},
};
use std::mem::offset_of;

const _: () = {
	let ptr = size_of::<usize>();
	assert!(size_of::<sys::spa_pod>() == 8 && offset_of!(sys::spa_pod, type_) == 4);
	assert!(size_of::<sys::spa_chunk>() == 16 && offset_of!(sys::spa_chunk, flags) == 12);
	assert!(size_of::<sys::spa_data>() == 24 + 2 * ptr && offset_of!(sys::spa_data, chunk) == 24 + ptr);
	assert!(size_of::<sys::spa_buffer>() == 8 + 2 * ptr && offset_of!(sys::spa_buffer, datas) == 8 + ptr);
	assert!(size_of::<sys::spa_meta>() == 8 + ptr && offset_of!(sys::spa_meta, data) == 8);
	assert!(size_of::<sys::spa_interface>() == 4 * ptr && offset_of!(sys::spa_interface, cb) == 2 * ptr);
	assert!(size_of::<sys::spa_audio_info_raw>() == 272 && offset_of!(sys::spa_audio_info_raw, position) == 16);
	assert!(offset_of!(sys::spa_video_info_raw, color_primaries) == 80);
	assert!(size_of::<sys::spa_video_info_raw>() == 84usize.next_multiple_of(align_of::<u64>()));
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
	positions[..2].copy_from_slice(&[sys::SPA_AUDIO_CHANNEL_FL, sys::SPA_AUDIO_CHANNEL_FR]);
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
	filtered.splice(36..36, [32, sys::SPA_TYPE_Choice, sys::SPA_CHOICE_None, 0]);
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
	let mut bytes = words(&[1, 0, 25, 50, 1, 2, 28, sys::SPA_VIDEO_FORMAT_RGBA, 1, 1, 4, 20]);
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
fn interface_uses_callback_data() {
	#[repr(C)]
	struct Methods {
		version: u32,
		sync: Option<unsafe extern "C" fn(*mut std::ffi::c_void, i32) -> i32>,
	}
	unsafe extern "C" fn sync(data: *mut std::ffi::c_void, seq: i32) -> i32 {
		unsafe { *data.cast::<i32>() + seq }
	}
	let methods = Methods {
		version: 0,
		sync: Some(sync),
	};
	let mut n = 39;
	let iface = sys::spa_interface {
		type_: std::ptr::null(),
		version: 0,
		cb: sys::spa_callbacks {
			funcs: std::ptr::from_ref(&methods).cast(),
			data: std::ptr::from_mut(&mut n).cast(),
		},
	};
	let ptr = std::ptr::from_ref(&iface);
	assert_eq!(unsafe { spa::spa_interface_call_method!(ptr, Methods, sync, 3) }, 42);
	assert_eq!(
		unsafe { spa::spa_interface_call_method!(ptr, Methods, version = 1, sync, 3) },
		None
	);
}
