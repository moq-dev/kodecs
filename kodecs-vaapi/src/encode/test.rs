use super::{coded_size, quantizers, Codec, Encoder};
use crate::dmabuf::{DmaBuf, Plane};
use crate::mock::{Mock, Segment, State};
use crate::testing::encode_config;
use crate::testing::Unit as Encoded;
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

fn ring(depth: usize) -> (Encoder, std::sync::Arc<Mock>) {
	let (display, mock) = Mock::open(State {
		coded: vec![Segment::new(0, &[1]), Segment::new(0, &[2, 3])],
		..State::default()
	});
	let mut config = encode_config(64, 64, 2_000_000, 30);
	config.queue_depth = depth.try_into().unwrap();
	(Encoder::from_display(config, (24, 51), display).unwrap(), mock)
}

#[test]
fn submission_polling_and_flush_reuse_each_slot() {
	let (mut encoder, mock) = ring(3);
	let mut out = vec![9];
	let picture = vec![128; 64 * 64 * 3 / 2];
	for batch in 0..2 {
		for forced in [false, true, false] {
			encoder.submit_nv12(&picture, forced).unwrap();
		}
		assert!(encoder.is_full());
		let error = encoder.submit_nv12(&picture, true).unwrap_err();
		assert!(matches!(error, Error::QueueFull), "{error:?}");
		mock.state().busy = true;
		assert!(encoder.try_receive(&mut out).unwrap().is_none());
		assert_eq!(out, [9]);
		assert_eq!(mock.state().syncs, batch * 3);
		mock.state().busy = false;
		assert_eq!(encoder.try_receive(&mut out).unwrap().unwrap().keyframe, batch == 0);
		encoder.flush().unwrap();
		encoder.flush().unwrap();
		assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
		assert!(!encoder.receive(&mut out).unwrap().unwrap().keyframe);
		assert!(encoder.receive(&mut out).unwrap().is_none());
		assert_eq!(out, [9, 1, 2, 3, 1, 2, 3, 1, 2, 3]);
		assert_eq!(mock.state().created_images, 3);
		assert_eq!(mock.state().syncs, (batch + 1) * 3);
		out.truncate(1);
	}
}

#[test]
fn shared_input_returns_after_both_encoders_finish() {
	use std::sync::Arc;
	let (mut a, _) = ring(1);
	let (mut b, mock) = ring(1);
	let buffer = Arc::new(dmabuf(64));
	a.submit_dmabuf(buffer.clone(), false).unwrap();
	b.submit_dmabuf(buffer, false).unwrap();
	let mut out = Vec::new();
	let returned = a.receive(&mut out).unwrap().unwrap().input.unwrap();
	let returned = Arc::try_unwrap(returned).expect_err("the second encoder still reads it");
	drop(b);
	assert_eq!(mock.state().syncs, 1);
	Arc::try_unwrap(returned).expect("drop releases the last share after syncing");
}

#[test]
fn overflow_drops_dependents_and_releases_every_input() {
	use std::sync::Arc;
	for (depth, forced) in [(1, false), (1, true), (3, false), (3, true)] {
		let (mut encoder, mock) = ring(depth);
		let mut out = Vec::new();
		encoder.submit_dmabuf(Arc::new(dmabuf(64)), false).unwrap();
		assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
		let buffers: Vec<_> = (0..depth).map(|_| Arc::new(dmabuf(64))).collect();
		for (i, buffer) in buffers.iter().enumerate() {
			encoder.submit_dmabuf(buffer.clone(), forced && i == 0).unwrap();
		}
		mock.state().coded[1].status = crate::bindings::VA_CODED_BUF_STATUS_SLICE_OVERFLOW_MASK;
		encoder.receive(&mut out).unwrap_err();
		assert_eq!(out, [1, 2, 3], "the failed picture appended a prefix");
		assert!(encoder.receive(&mut out).unwrap().is_none());
		assert_eq!(mock.state().syncs, 1 + depth);
		for buffer in buffers {
			Arc::try_unwrap(buffer).expect("failed queue still holds input");
		}
		mock.state().coded[1].status = 0;
		encoder.submit_dmabuf(Arc::new(dmabuf(64)), false).unwrap();
		assert_eq!(
			encoder.receive(&mut out).unwrap().unwrap().keyframe,
			forced || depth > 1
		);
	}
}

#[test]
fn flush_keeps_the_completed_prefix_before_a_sync_failure() {
	let (mut encoder, mock) = ring(3);
	let frame = vec![128; 64 * 64 * 3 / 2];
	for _ in 0..3 {
		encoder.submit_nv12(&frame, false).unwrap();
	}
	mock.state().undecodable = vec![encoder.slots[1].input.id()];
	encoder.flush().unwrap_err();
	assert_eq!(mock.state().syncs, 3);
	let surviving_recon = encoder.slots[0].job.as_ref().unwrap().recon;
	mock.state().undecodable.clear();
	encoder.submit_nv12(&frame, false).unwrap();
	let recovered_recon = encoder.slots[1].job.as_ref().unwrap().recon;
	assert_ne!(recovered_recon, surviving_recon);
	let mut out = Vec::new();
	assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	assert!(encoder.receive(&mut out).unwrap().is_none());
	assert_eq!(mock.state().syncs, 4);
}

#[test]
fn default_and_excessive_depth() {
	let mut config = super::Config::new(
		Codec::H264,
		64,
		64,
		30,
		2_000_000.try_into().unwrap(),
		30.try_into().unwrap(),
	);
	assert_eq!(config.queue_depth.get(), 1);
	config.queue_depth = 9.try_into().unwrap();
	assert!(Encoder::new(config).err().unwrap().to_string().contains("queue depth"));
}

/// Cross-check actual coded references and repeated slot wraparound against software.
#[test]
#[ignore = "requires a VA-API render node and FFmpeg"]
fn three_in_flight_round_trip_in_order() {
	use crate::testing::{device, ffmpeg_decode, nv12_frame};
	let (width, height) = (640, 512);
	for codec in super::tests::codecs_with_av1() {
		let mut config = encode_config(width, height, 4_000_000, 30);
		config.device = Some(device());
		config.codec = codec;
		config.queue_depth = 3.try_into().unwrap();
		let mut encoder = Encoder::new(config).unwrap();
		let mut stream = Vec::new();
		let frames: Vec<_> = (0..10).map(|i| nv12_frame(width, height, i)).collect();
		let mut received = 0;
		let mut units = Vec::new();
		let mut take = |encoder: &mut Encoder| {
			let start = stream.len();
			let packet = encoder
				.try_receive(&mut stream)
				.unwrap()
				.unwrap_or_else(|| encoder.receive(&mut stream).unwrap().unwrap());
			assert_eq!(packet.keyframe, matches!(received, 0 | 4 | 5));
			units.push(stream[start..].to_vec());
			received += 1;
		};
		for (i, frame) in frames.iter().enumerate() {
			encoder.submit_nv12(frame, matches!(i, 4 | 5)).unwrap();
			if encoder.is_full() {
				take(&mut encoder);
			}
		}
		encoder.flush().unwrap();
		take(&mut encoder);
		take(&mut encoder);
		assert!(encoder.receive(&mut stream).unwrap().is_none());
		let reference = ffmpeg_decode(codec, &stream);
		let size = frames[0].len();
		assert_eq!(reference.len(), frames.len() * size);
		for (frame, actual) in frames.iter().zip(reference.chunks_exact(size)) {
			assert!(
				super::tests::luma_psnr(frame, actual, width, height) > 35.0,
				"{codec:?} prediction drift"
			);
		}
		if codec == Codec::Av1 {
			continue;
		}
		let mut config = crate::decode::Config::new();
		config.device = Some(device());
		config.codec = codec;
		config.queue_depth = 3.try_into().unwrap();
		let mut decoder = crate::decode::Decoder::new(config).unwrap();
		let mut out = Vec::new();
		let mut index = 0;
		let mut check = |decoder: &mut crate::decode::Decoder| {
			let frame = decoder
				.try_receive(&mut out)
				.unwrap()
				.unwrap_or_else(|| decoder.receive(&mut out).unwrap().unwrap());
			assert_eq!(frame.timestamp, index as u64);
			assert!(
				out == reference[index * size..(index + 1) * size],
				"{codec:?} picture {index}"
			);
			index += 1;
		};
		for (step, unit) in units.iter().enumerate() {
			decoder.submit(unit, step as u64).unwrap();
			if decoder.is_full() {
				check(&mut decoder);
			}
		}
		decoder.flush();
		check(&mut decoder);
		check(&mut decoder);
		assert_eq!(index, frames.len());
		assert!(decoder.receive(&mut out).unwrap().is_none());
	}
}
