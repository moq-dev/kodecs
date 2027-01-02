use super::{Codec, Encoder, Error, coded_size, quantizers};
use crate::dmabuf::{DmaBuf, Plane};
use crate::mock::{Mock, Segment, State, SurfaceStatus};
use crate::testing::Unit as Encoded;
use crate::testing::encode_config;
use crate::{Color, VA_FOURCC_NV12, VAEntrypoint};

#[test]
fn probe_distinguishes_missing_encode_support_from_a_failed_query() {
	let (display, mock) = Mock::open(State::default());
	// The mock lacks AV1 entirely and only decodes H.265.
	for codec in [Codec::Av1, Codec::H265] {
		assert!(matches!(super::probe(&display, codec), Err(Error::Unsupported(_))));
	}
	mock.state().fail_entrypoints = true;
	assert!(matches!(super::probe(&display, Codec::Av1), Err(Error::Driver(_))));
}

#[test]
fn surface_attribute_integer_helper_ignores_other_types() {
	use crate::VASurfaceAttribType::{VASurfaceAttribMinHeight, VASurfaceAttribMinWidth};
	let integer = crate::VASurfaceAttrib {
		type_: VASurfaceAttribMinWidth,
		flags: 0,
		value: 640.into(),
	};
	let float = crate::VASurfaceAttrib {
		type_: VASurfaceAttribMinWidth,
		flags: 0,
		value: 640.0f32.into(),
	};
	assert_eq!(
		super::surface_attrib_i32(&[float, integer], VASurfaceAttribMinWidth),
		Some(640)
	);
	assert_eq!(super::surface_attrib_i32(&[float], VASurfaceAttribMinWidth), None);
	assert_eq!(super::surface_attrib_i32(&[integer], VASurfaceAttribMinHeight), None);
	assert_eq!(super::alignment(&[integer]), 0);
}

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

/// Every IDR carries the parameter sets the driver takes and no others, and every picture its slice header.
#[test]
fn only_the_packed_headers_the_driver_takes_are_sent() {
	use crate::bindings::VAEncPackedHeaderType::{
		VAEncPackedHeaderPicture, VAEncPackedHeaderSequence, VAEncPackedHeaderSlice,
	};
	use crate::bindings::{VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_SEQUENCE, VA_ENC_PACKED_HEADER_SLICE};
	let kinds = [
		(VA_ENC_PACKED_HEADER_SEQUENCE, VAEncPackedHeaderSequence),
		(VA_ENC_PACKED_HEADER_PICTURE, VAEncPackedHeaderPicture),
		(VA_ENC_PACKED_HEADER_SLICE, VAEncPackedHeaderSlice),
	];
	let picture = vec![0; 64 * 64 * 3 / 2];
	let taken_values: &[usize] = if cfg!(miri) {
		&[0, 1, 3, 7]
	} else {
		&[0, 1, 2, 3, 4, 5, 6, 7]
	};
	for &taken in taken_values {
		let offered: Vec<_> = (kinds.iter().enumerate())
			.filter(|(index, _)| taken & (1 << index) != 0)
			.map(|(_, &kind)| kind)
			.collect();
		let (display, mock) = Mock::open(State {
			coded: vec![Segment::new(0, &[7])],
			headers: Some(Vec::new()),
			packed_headers: Some(offered.iter().fold(0, |bits, (bit, _)| bits | bit)),
			..State::default()
		});
		let mut encoder =
			Encoder::from_display(encode_config(64, 64, 2_000_000, 100), (24, 51), display).expect("open");
		for idr in [true, false] {
			mock.state().packed.clear();
			mock.state().headers.as_mut().unwrap().clear();
			assert_eq!(encoder.encode_nv12(&picture, false).expect("encode"), coded(idr));
			let expected: Vec<_> = (offered.iter())
				.map(|&(_, kind)| kind)
				.filter(|&kind| idr || kind == VAEncPackedHeaderSlice)
				.collect();
			assert_eq!(mock.state().packed, expected, "IDR {idr}, driver takes {offered:?}");
			// Exact EBSP and valid bit counts captured from the pre-port
			// encoder at ab8f004b for 64x64, 30 fps, 2 Mbps, GOP 100.
			let bytes: Vec<_> = expected
				.iter()
				.map(|&kind| match kind {
					k if k == VAEncPackedHeaderSequence => (
						256,
						vec![
							0, 0, 0, 1, 103, 77, 0, 40, 136, 137, 66, 19, 96, 45, 65, 128, 65, 144, 0, 0, 3, 0, 16, 0,
							0, 3, 3, 192, 218, 8, 132, 106,
						],
					),
					k if k == VAEncPackedHeaderPicture => (64, vec![0, 0, 0, 1, 104, 238, 60, 128]),
					_ if idr => (75, vec![0, 0, 0, 1, 101, 184, 0, 128, 1, 224]),
					_ => (74, vec![0, 0, 0, 1, 33, 224, 4, 0, 135, 192]),
				})
				.collect();
			assert_eq!(mock.state().headers.as_ref().unwrap(), &bytes);
		}
	}
}

#[test]
fn an_unknown_framerate_reaches_the_driver_as_one() {
	for (framerate, sent) in [(0, 1), (1, 1), (30, 30), (u32::from(u16::MAX), u32::from(u16::MAX))] {
		let (display, mock) = Mock::open(State {
			coded: vec![Segment::new(0, &[7])],
			..State::default()
		});
		let config = super::Config {
			framerate,
			..encode_config(64, 64, 2_000_000, 100)
		};
		let mut encoder = Encoder::from_display(config, (24, 51), display).expect("open");
		encoder.encode_nv12(&[0; 64 * 64 * 3 / 2], false).expect("encode");
		assert_eq!(mock.state().framerates, [1 << 16 | sent], "{framerate} fps");
	}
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

	for (name, width, entrypoint, broken, refused, idr_after_failure) in [
		("import in place", 64, encode, refuse_import, true, false),
		("import to scale", 128, process, refuse_import, true, false),
		("find a video processor", 128, process, lack_vpp, true, false),
		(
			"configure the video processor",
			128,
			process,
			fail_configs,
			false,
			false,
		),
		(
			"look for a video processor",
			128,
			process,
			fail_entrypoints,
			false,
			false,
		),
		("submit the blit", 128, process, refuse_picture, true, false),
		("finish the blit", 128, process, fail_sync, false, false),
		("allocate", 128, process, fail_buffers, false, false),
		("submit the encode in place", 64, encode, refuse_picture, false, true),
		("submit the encode", 128, encode, refuse_picture, false, true),
		("finish the encode", 64, encode, fail_sync, false, false),
		("read the encode", 64, encode, fail_map, false, false),
	] {
		for keyframe in [false, true] {
			let (mut encoder, mock) = fake_encoder(100);
			// Uploaded, so the video processor is not open yet.
			assert_eq!(encoder.encode_nv12(&picture, false).expect("the first"), coded(true));
			broken(&mut mock.state(), entrypoint);
			let result = encoder.encode_dmabuf(dmabuf(width), keyframe);
			assert_eq!(matches!(result, Err(Error::Refused(_))), refused, "{name}: {result:?}");
			assert_eq!(
				matches!(
					result,
					Err(Error::Driver(_) | Error::Processing(crate::vpp::Error::Driver(_)))
				),
				!refused,
				"{name}: {result:?}"
			);

			{
				let mut state = mock.state();
				(state.refuse_imports, state.fail_map, state.fail_buffers) = (false, false, false);
				(state.refuse_pictures, state.fail_sync) = (vec![], vec![]);
				(state.lacks_vpp, state.fail_entrypoints, state.fail_configs) = (false, false, false);
			}
			assert_eq!(
				encoder.encode_nv12(&picture, false).expect(name),
				coded(if idr_after_failure { true } else { keyframe }),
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
	mock.state().undecodable.clear();
	encoder.submit_nv12(&frame, false).unwrap();
	let mut out = Vec::new();
	assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	assert!(encoder.receive(&mut out).unwrap().is_none());
	assert_eq!(mock.state().syncs, 4);
}

#[test]
fn leaks_ambiguous_sync_poisoned_encoder() {
	let (mut encoder, mock) = fake_encoder(100);
	let frame = vec![128; 64 * 64 * 3 / 2];
	encoder.submit_nv12(&frame, false).unwrap();
	let encode = VAEntrypoint::VAEntrypointEncSlice;
	{
		let mut state = mock.state();
		state.fail_sync = vec![encode];
		state.busy = true;
	}
	assert!(encoder.receive(&mut Vec::new()).is_err());
	assert!(encoder.submit_nv12(&frame, false).is_err());
	// The session intentionally retains its VA handles and never terminates this display.
}

#[test]
fn a_ready_or_skipped_sync_failure_recovers_the_encoder() {
	for status in [SurfaceStatus::Ready, SurfaceStatus::Skipped] {
		let (mut encoder, mock) = fake_encoder(100);
		let frame = vec![128; 64 * 64 * 3 / 2];
		encoder.submit_nv12(&frame, false).unwrap();
		let surface = encoder.slots[0].input.id();
		{
			let mut state = mock.state();
			state.fail_sync = vec![VAEntrypoint::VAEntrypointEncSlice];
			state.surface_status.insert(surface, status);
		}
		encoder.receive(&mut Vec::new()).unwrap_err();
		assert!(!encoder.dead, "confirmed idle must not poison the session");
		mock.state().fail_sync.clear();
		encoder
			.submit_nv12(&frame, false)
			.expect("retry after an idle sync error");
	}
}

#[test]
fn leaks_busy_or_unqueryable_sync_poisoned_encoder() {
	for status in [SurfaceStatus::Busy, SurfaceStatus::QueryError] {
		let (mut encoder, mock) = fake_encoder(100);
		let frame = vec![128; 64 * 64 * 3 / 2];
		encoder.submit_nv12(&frame, false).unwrap();
		let surface = encoder.slots[0].input.id();
		{
			let mut state = mock.state();
			state.fail_sync = vec![VAEntrypoint::VAEntrypointEncSlice];
			state.surface_status.insert(surface, status);
		}
		assert!(encoder.receive(&mut Vec::new()).is_err());
		assert!(encoder.dead, "{status:?} must poison the session");
		assert!(encoder.submit_nv12(&frame, false).is_err());
		drop(encoder);
		assert!(!mock.state().terminated(), "poisoned handles suppress teardown");
	}
}

#[test]
fn leaks_ambiguous_dmabuf_sync_keeps_the_input_share() {
	use std::sync::Arc;

	let (mut encoder, mock) = fake_encoder(100);
	let input = Arc::new(dmabuf(64));
	encoder.submit_dmabuf(Arc::clone(&input), false).unwrap();
	let surface = match &encoder.slots[0].job.as_ref().unwrap().source {
		super::Source::Direct(surface) => surface.id(),
		_ => panic!("the matching NV12 input is imported directly"),
	};
	{
		let mut state = mock.state();
		state.fail_sync = vec![VAEntrypoint::VAEntrypointEncSlice];
		state.surface_status.insert(surface, SurfaceStatus::Busy);
	}
	assert!(encoder.receive(&mut Vec::new()).is_err());
	drop(encoder);
	assert!(
		Arc::try_unwrap(input).is_err(),
		"poisoned encoder retains the DMA-BUF share"
	);
	assert!(!mock.state().terminated(), "poisoned handles suppress teardown");
}

#[test]
fn a_mid_picture_failure_rebuilds_the_encoder_and_forces_an_idr() {
	let (mut encoder, mock) = fake_encoder(100);
	let frame = vec![128; 64 * 64 * 3 / 2];
	mock.state().refuse_renders = vec![VAEntrypoint::VAEntrypointEncSlice];
	encoder.submit_nv12(&frame, false).unwrap_err();
	assert_eq!(mock.state().live_contexts(), 1, "the failed context is discarded");
	mock.state().refuse_renders.clear();
	mock.state().rate_controls.clear();
	encoder
		.submit_nv12(&frame, false)
		.expect("the rebuilt context accepts an IDR");
	let mut out = Vec::new();
	assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	encoder.submit_nv12(&frame, false).unwrap();
	assert!(!encoder.receive(&mut out).unwrap().unwrap().keyframe);
	// Safe because the bitfield view covers the whole union.
	let resets: Vec<_> = (mock.state().rate_controls.iter())
		.map(|rc| unsafe { rc.rc_flags.bits.reset() })
		.collect();
	assert_eq!(
		resets,
		[1, 0],
		"only the rebuilt context's first picture resets rate control"
	);
}

/// Everything is idle once the old context can go, so a rebuild that fails closes the session
/// without the leak an ambiguous sync needs.
#[test]
fn a_failed_encoder_rebuild_closes_the_session_without_leaking() {
	use std::sync::Arc;

	let refuse_context: fn(&mut State) = |state| state.fail_contexts = true;
	let refuse_input: fn(&mut State) = |state| state.surfaces_left = Some(1);
	let refuse_recon: fn(&mut State) = |state| state.surfaces_left = Some(4);
	for (name, broken) in [
		("context", refuse_context),
		("input surfaces", refuse_input),
		("reconstructed surfaces", refuse_recon),
	] {
		let (mut encoder, mock) = ring(2);
		let frame = vec![128; 64 * 64 * 3 / 2];
		encoder.submit_nv12(&frame, false).unwrap();
		encoder.receive(&mut Vec::new()).unwrap();
		let inputs = [(); 2].map(|()| Arc::new(dmabuf(64)));
		encoder.submit_dmabuf(Arc::clone(&inputs[0]), false).unwrap();
		{
			let mut state = mock.state();
			state.refuse_pictures = vec![VAEntrypoint::VAEntrypointEncSlice];
			broken(&mut state);
			// The import of the picture that fails takes one of them.
			state.surfaces_left = state.surfaces_left.map(|left| left + 1);
		}
		encoder.submit_dmabuf(Arc::clone(&inputs[1]), false).expect_err(name);
		assert_eq!(mock.state().live_contexts(), 0, "{name}");
		assert_eq!(mock.state().live_surfaces(), 0, "{name}");
		for input in inputs {
			Arc::try_unwrap(input).expect("a failed rebuild returns every input share");
		}

		assert!(!encoder.is_full(), "{name}: an empty encoder is not full");
		let error = encoder.submit_nv12(&frame, false).expect_err("the session is closed");
		assert!(error.to_string().contains("poisoned"), "{name}: {error}");
		encoder.receive(&mut Vec::new()).expect_err("the session is closed");
		drop(encoder);
		assert!(mock.state().terminated(), "{name}: the display outlived the encoder");
	}
}

/// A picture before the failed one may wedge too. The context then leaks with the failed picture
/// still begun on its imported input, which the mock refuses to see destroyed.
#[test]
fn leaks_ambiguous_rebuild_sync_retains_the_failed_input() {
	use crate::mock::Call;
	use std::sync::Arc;

	let encode = VAEntrypoint::VAEntrypointEncSlice;
	let refuse_render: fn(&mut State, VAEntrypoint::Type) = |state, encode| state.refuse_renders = vec![encode];
	let refuse_end: fn(&mut State, VAEntrypoint::Type) = |state, encode| state.refuse_pictures = vec![encode];
	for refuse in [refuse_render, refuse_end] {
		let (mut encoder, mock) = ring(2);
		let inputs = [(); 2].map(|()| Arc::new(dmabuf(64)));
		encoder.submit_dmabuf(Arc::clone(&inputs[0]), false).unwrap();
		let super::Source::Direct(earlier) = &encoder.slots[0].job.as_ref().unwrap().source else {
			panic!("the matching NV12 input is imported directly");
		};
		let earlier = earlier.id();
		mock.take_calls();
		{
			let mut state = mock.state();
			state.surface_status.insert(earlier, SurfaceStatus::Busy);
			refuse(&mut state, encode);
		}
		encoder.submit_dmabuf(Arc::clone(&inputs[1]), false).unwrap_err();
		assert!(encoder.dead, "an ambiguous sync must poison the session");
		drop(encoder);
		let destroyed = |call: &Call| matches!(call, Call::DestroySurface(_) | Call::DestroyContext(_));
		assert!(!mock.take_calls().iter().any(destroyed));
		for input in inputs {
			Arc::try_unwrap(input).expect_err("a poisoned encoder retains both DMA-BUF shares");
		}
	}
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

#[test]
fn allocation_failure_does_not_commit_a_forced_idr() {
	let (mut encoder, _mock) = fake_encoder(60);
	let pixels = [128; 6144];
	assert!(encoder.encode_nv12(&pixels, false).unwrap().keyframe);
	for error in [
		Error::Allocation(Vec::<u8>::new().try_reserve(usize::MAX).unwrap_err()),
		crate::vpp::Error::Allocation(Vec::<u32>::new().try_reserve(usize::MAX).unwrap_err()).into(),
		Error::H264(kodecs_h264::Error::OutOfMemory),
		Error::H265(kodecs_h265::WriteError::OutOfMemory),
	] {
		let before = (encoder.counter, encoder.idrs, encoder.reference, encoder.pending);
		encoder
			.request(true, |_, plan| {
				assert!(plan.job.key);
				Err(error)
			})
			.unwrap_err();
		assert_eq!(
			before,
			(encoder.counter, encoder.idrs, encoder.reference, encoder.pending)
		);
	}
	assert!(!encoder.encode_nv12(&pixels, false).unwrap().keyframe);
}

#[test]
fn depths_one_two_four_wrap_and_recover_mid_queue() {
	use std::sync::Arc;

	let frame = vec![128; 64 * 64 * 3 / 2];
	for depth in [1, 2, 4] {
		let (mut encoder, mock) = ring(depth);
		let mut out = Vec::new();
		let mut submitted = 0usize;
		let mut received = 0usize;
		for _ in 0..depth * 3 {
			let buf = Arc::new(dmabuf(64));
			encoder.submit_dmabuf(Arc::clone(&buf), false).unwrap();
			submitted += 1;
			if encoder.is_full() {
				assert!(matches!(encoder.submit_nv12(&frame, false), Err(Error::QueueFull)));
				let pkt = encoder.receive(&mut out).unwrap().unwrap();
				assert_eq!(pkt.keyframe, received == 0);
				assert!(pkt.input.is_some());
				received += 1;
			}
			drop(buf);
		}
		encoder.flush().unwrap();
		while let Some(pkt) = encoder.receive(&mut out).unwrap() {
			assert_eq!(pkt.keyframe, received == 0);
			received += 1;
		}
		assert_eq!(received, submitted);
		// Full queue on Drop syncs every in-flight picture before teardown.
		let syncs_before = mock.state().syncs;
		let held: Vec<_> = (0..depth).map(|_| Arc::new(dmabuf(64))).collect();
		for buf in &held {
			encoder.submit_dmabuf(Arc::clone(buf), false).unwrap();
		}
		assert!(encoder.is_full());
		drop(encoder);
		assert_eq!(mock.state().syncs, syncs_before + depth);
		assert!(mock.state().terminated());
		for buf in held {
			Arc::try_unwrap(buf).expect("drop released every DMA-BUF share");
		}
	}

	// Depth 4: mid-queue sync failure during flush preserves completed prefix and releases tail shares.
	{
		let (mut encoder, mock) = ring(4);
		let bufs: Vec<_> = (0..4).map(|_| Arc::new(dmabuf(64))).collect();
		for buf in &bufs {
			encoder.submit_dmabuf(Arc::clone(buf), false).unwrap();
		}
		let mid_surface = match &encoder.slots[2].job.as_ref().unwrap().source {
			super::Source::Direct(surface) => surface.id(),
			_ => panic!("expected direct NV12 import"),
		};
		mock.state().undecodable = vec![mid_surface];
		encoder.flush().unwrap_err();
		assert_eq!(mock.state().syncs, 4, "all four slots synced before releasing tail");
		mock.state().undecodable.clear();
		// Slots 2 and 3 were discarded and their shares returned; slots 0 and 1 remain queued.
		let mut bufs = bufs.into_iter();
		let b0 = bufs.next().unwrap();
		let b1 = bufs.next().unwrap();
		Arc::try_unwrap(bufs.next().unwrap()).expect("failed slot 2 share released");
		Arc::try_unwrap(bufs.next().unwrap()).expect("dependent slot 3 share released");
		let mut out = Vec::new();
		let p0 = encoder.receive(&mut out).unwrap().unwrap();
		let p1 = encoder.receive(&mut out).unwrap().unwrap();
		assert!(p0.keyframe && !p1.keyframe);
		drop((p0, p1));
		Arc::try_unwrap(b0).expect("slot 0 share released");
		Arc::try_unwrap(b1).expect("slot 1 share released");
		assert!(encoder.receive(&mut out).unwrap().is_none());
		// Next submission starts a new IDR cleanly.
		encoder.submit_nv12(&frame, false).unwrap();
		assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
	}

	// Depth 4: mid-picture driver failure on slot 2 with 2 frames already pending rebuilds cleanly.
	for refuse_render in [true, false] {
		let (mut encoder, mock) = ring(4);
		let b0 = Arc::new(dmabuf(64));
		let b1 = Arc::new(dmabuf(64));
		let b2 = Arc::new(dmabuf(64));
		encoder.submit_dmabuf(Arc::clone(&b0), false).unwrap();
		encoder.submit_dmabuf(Arc::clone(&b1), false).unwrap();
		if refuse_render {
			mock.state().refuse_renders = vec![VAEntrypoint::VAEntrypointEncSlice];
		} else {
			mock.state().refuse_pictures = vec![VAEntrypoint::VAEntrypointEncSlice];
		}
		encoder.submit_dmabuf(Arc::clone(&b2), false).unwrap_err();
		{
			let mut state = mock.state();
			state.refuse_renders.clear();
			state.refuse_pictures.clear();
		}
		for b in [b0, b1, b2] {
			Arc::try_unwrap(b).expect("mid-queue rebuild released every input share");
		}
		assert_eq!(mock.state().live_contexts(), 1);
		encoder.submit_nv12(&frame, false).unwrap();
		assert!(encoder.receive(&mut Vec::new()).unwrap().unwrap().keyframe);
		drop(encoder);
		assert!(mock.state().terminated());
	}
}
