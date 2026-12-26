use super::{coded_size, quantizers, Codec, Encoded, Encoder};
use crate::dmabuf::{DmaBuf, Plane};
use crate::mock::{Mock, Segment, State};
use crate::testing::encode_config;
use crate::{Color, Error, VAEntrypoint, VA_FOURCC_NV12};

#[test]
fn a_size_past_usize_or_u32_is_refused() {
	coded_size((u32::MAX, 16)).expect_err("a width past u32 once rounded up");
	#[cfg(target_pointer_width = "64")]
	coded_size((u32::MAX - 15, u32::MAX - 15)).expect_err("three times the area overflows usize");
}

#[test]
fn quantizer_bounds_follow_the_codec() {
	for codec in [Codec::H264, Codec::H265] {
		assert_eq!(quantizers(codec, None).unwrap(), (24, 51));
		assert!(quantizers(codec, Some(&(0..=52))).is_err());
	}
	assert_eq!(quantizers(Codec::Av1, None).unwrap(), (32, 255));
	assert_eq!(quantizers(Codec::Av1, Some(&(0..=255))).unwrap(), (0, 255));
	for codec in [Codec::H264, Codec::H265, Codec::Av1] {
		assert_eq!(quantizers(codec, Some(&(1..=1))).unwrap(), (1, 1));
		assert!(quantizers(codec, Some(&(0..=0))).is_err());
		let mut empty = 5..=5;
		empty.next();
		assert!(quantizers(codec, Some(&empty)).is_err());
	}
}

/// A still scene turns to fresh noise halfway through a three-second clip.
/// A ten-second GOP keeps periodic IDRs out of the rate measurement.
#[test]
#[ignore = "requires a VA-API render node"]
fn a_still_scene_turning_busy_holds_the_bitrate() {
	use super::Config;
	use crate::testing::device;

	for codec in [Codec::H264, Codec::H265] {
		let config = Config {
			codec,
			device: Some(device()),
			..encode_config(640, 360, 2_000_000, 300)
		};
		let fps = config.framerate as usize;
		let width = config.width as usize;
		let pixels = width * config.height as usize;
		let mut encoder = Encoder::new(config).expect("open encoder");
		let mut frame = vec![128; pixels * 3 / 2];
		// Grayscale RGB to limited-range NV12 with neutral chroma.
		let luma = |gray: u8| 16 + ((220 * u16::from(gray) + 128) >> 8) as u8;
		for (i, sample) in frame[..pixels].iter_mut().enumerate() {
			let (x, y) = (i % width, i / width);
			*sample = luma((((x * 7) ^ (y * 13)) & 0xff) as u8 / 2 + ((x / 9 + y / 5) % 2) as u8 * 64);
		}
		let mut noise = 0x2545_f491_4f6c_dd1d_u64;
		let mut sizes = Vec::new();
		for step in 0..3 * fps {
			if step >= 3 * fps / 2 {
				for sample in &mut frame[..pixels] {
					noise ^= noise << 13;
					noise ^= noise >> 7;
					noise ^= noise << 17;
					*sample = luma(noise as u8);
				}
			}
			sizes.push(encoder.encode_nv12(&frame, false).expect("encode").data.len());
		}
		let peak = sizes[fps..]
			.windows(fps)
			.map(|w| w.iter().sum::<usize>() * 8)
			.max()
			.unwrap();
		// The downstream 2 Mbit/s test allows 30% overshoot in any settled second.
		eprintln!("{codec:?} peaked at {peak} bits/s");
		assert!(peak <= 2_600_000, "{codec:?} peaked at {peak} bits/s");
	}
}

/// An H.264 encoder on a fake driver that codes every picture to one byte.
fn fake_encoder(gop: u32) -> (Encoder, std::sync::Arc<Mock>) {
	let (display, mock) = Mock::open(State {
		coded: vec![Segment::new(0, &[7])],
		..State::default()
	});
	let encoder = Encoder::from_display(encode_config(64, 64, 2_000_000, gop), (24, 51), display).expect("open");
	(encoder, mock)
}

/// A linear NV12 buffer of `width` by 64, which the fake never reads.
fn dmabuf(width: u32) -> DmaBuf {
	DmaBuf {
		drm_format: VA_FOURCC_NV12,
		modifier: 0,
		width,
		height: 64,
		planes: [0, width * 64].map(|offset| Plane { offset, pitch: width }).to_vec(),
		fd: std::fs::File::open("/dev/null").expect("open /dev/null").into(),
		color: None,
	}
}

fn p010_dmabuf(color: Option<Color>) -> DmaBuf {
	DmaBuf {
		drm_format: crate::dmabuf::drm::P010,
		modifier: 0,
		width: 64,
		height: 64,
		planes: [0, 64 * 64 * 2].map(|offset| Plane { offset, pitch: 128 }).to_vec(),
		fd: std::fs::File::open("/dev/null").expect("open /dev/null").into(),
		color,
	}
}

fn coded(keyframe: bool) -> Encoded {
	Encoded {
		data: vec![7],
		keyframe,
	}
}

#[test]
fn a_keyframe_is_flagged_when_due_or_forced() {
	let (mut encoder, _mock) = fake_encoder(3);
	let picture = vec![0; 64 * 64 * 3 / 2];
	// The group starts over at the forced one.
	for (step, keyframe) in [true, false, true, false, false, true].into_iter().enumerate() {
		let unit = encoder.encode_nv12(&picture, step == 2).expect("encode");
		assert_eq!(unit, coded(keyframe), "picture {step}");
	}
	assert_eq!(
		encoder.encode_dmabuf(dmabuf(64), false).expect("in place"),
		coded(false)
	);
	assert_eq!(encoder.encode_dmabuf(dmabuf(128), true).expect("scaled"), coded(true));
}

#[test]
fn untagged_p010_is_refused_but_sdr_tagged_p010_is_converted() {
	let (mut encoder, mock) = fake_encoder(100);
	let refused = encoder.encode_dmabuf(p010_dmabuf(None), false);
	assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
	assert!(mock.state().imports.is_empty());
	let encoded = encoder
		.encode_dmabuf(p010_dmabuf(Some(Color::BT709)), false)
		.expect("SDR P010 converts");
	assert_eq!(encoded, coded(true));
}

/// Only an input the driver will not take is refused. Either way the next picture carries on the
/// group, and a keyframe asked of the lost one is still due.
#[test]
fn a_refused_dmabuf_is_told_from_a_failed_encode() {
	let encode = VAEntrypoint::VAEntrypointEncSlice;
	let process = VAEntrypoint::VAEntrypointVideoProc;
	type Break = fn(&mut State, u32);
	let refuse_import: Break = |state, _| state.refuse_imports = true;
	let refuse_picture: Break = |state, entrypoint| state.refuse_pictures = vec![entrypoint];
	let fail_sync: Break = |state, entrypoint| state.fail_sync = vec![entrypoint];
	let fail_map: Break = |state, _| state.fail_map = true;
	let fail_buffers: Break = |state, _| state.fail_buffers = true;
	let lack_vpp: Break = |state, _| state.lacks_vpp = true;
	let fail_entrypoints: Break = |state, _| state.fail_entrypoints = true;
	let fail_configs: Break = |state, _| state.fail_configs = true;
	let picture = vec![0; 64 * 64 * 3 / 2];

	for (name, width, entrypoint, broken, refused) in [
		("import in place", 64, encode, refuse_import, true),
		("import to scale", 128, process, refuse_import, true),
		("find a video processor", 128, process, lack_vpp, true),
		("configure the video processor", 128, process, fail_configs, false),
		("look for a video processor", 128, process, fail_entrypoints, false),
		("submit the blit", 128, process, refuse_picture, true),
		("finish the blit", 128, process, fail_sync, false),
		("allocate", 128, process, fail_buffers, false),
		("submit the encode in place", 64, encode, refuse_picture, false),
		("submit the encode", 128, encode, refuse_picture, false),
		("finish the encode", 64, encode, fail_sync, false),
		("read the encode", 64, encode, fail_map, false),
	] {
		for keyframe in [false, true] {
			let (mut encoder, mock) = fake_encoder(100);
			// Uploaded, so the video processor is not open yet.
			assert_eq!(encoder.encode_nv12(&picture, false).expect("the first"), coded(true));
			broken(&mut mock.state(), entrypoint);
			let result = encoder.encode_dmabuf(dmabuf(width), keyframe);
			assert_eq!(matches!(result, Err(Error::Refused(_))), refused, "{name}: {result:?}");
			assert_eq!(matches!(result, Err(Error::Failed(_))), !refused, "{name}: {result:?}");

			{
				let mut state = mock.state();
				(state.refuse_imports, state.fail_map, state.fail_buffers) = (false, false, false);
				(state.refuse_pictures, state.fail_sync) = (vec![], vec![]);
				(state.lacks_vpp, state.fail_entrypoints, state.fail_configs) = (false, false, false);
			}
			assert_eq!(
				encoder.encode_nv12(&picture, false).expect(name),
				coded(keyframe),
				"{name}"
			);
		}
	}
}

/// A format VA-API has no name for is refused without asking the driver.
#[test]
fn an_unnamed_format_is_refused() {
	let (mut encoder, mock) = fake_encoder(100);
	let buffer = DmaBuf {
		drm_format: u32::from_le_bytes(*b"ZZZZ"),
		..dmabuf(64)
	};
	let refused = encoder.encode_dmabuf(buffer, false);
	assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
	assert!(mock.state().imports.is_empty());
}
