//! Encoder, decoder and imported image lifecycles on the scripted driver.

use super::{COMPUTE, Fence, IMAGE_BYTES, LINEAR, Mock, Op, VIDEO, chain, state};
use crate::codec::profile;
use crate::resources::Buffer;
use crate::session::Session;
use crate::test::{config, n};
use crate::{
	Codec, Config, Device, DmaBufPlane, EncodedFrame, Encoder, Error, ExternalImageDesc, ExternalMemory, ImportedImage,
	Nv12Frame, PixelFormat, Timeline, fuzz,
};
use ash::vk;
use std::fs::File;
use std::num::NonZeroU64;
use std::os::fd::OwnedFd;

/// Small, as Miri interprets each sample's copies, yet cropped by more than a macroblock.
const VISIBLE: (usize, usize) = (38, 18);
/// What the driver's granularity makes of it.
const CODED: (usize, usize) = (64, 32);
/// What an encode writes by default.
const PICTURE: [u8; 5] = [1, 2, 3, 4, 5];

fn headers(codec: Codec) -> Vec<u8> {
	fuzz::parameter_sets(codec, (38, 18), (64, 32)).unwrap()
}

fn small(codec: Codec) -> Config {
	config(codec, 38, 18, 30, 500_000)
}

fn encoder(codec: Codec) -> (Mock, Encoder) {
	let mock = Mock::new(headers(codec));
	let device = mock.open(codec).unwrap();
	let encoder = Encoder::new(&device, small(codec)).unwrap();
	(mock, encoder)
}

fn pixels() -> Vec<u8> {
	(0..VISIBLE.0 * VISIBLE.1 * 3 / 2).map(|i| (i % 251) as u8).collect()
}

fn frame(pixels: &[u8]) -> Nv12Frame<'_> {
	Nv12Frame::packed(pixels, VISIBLE.0, VISIBLE.1).unwrap()
}

fn submit(encoder: &mut Encoder, timestamp: u64) -> Result<(), Error> {
	encoder.submit_nv12(frame(&pixels()), timestamp, false)
}

fn null() -> OwnedFd {
	File::open("/dev/null").unwrap().into()
}

/// Imports an `OPAQUE_FD` image, which any descriptor stands for.
fn import(device: &Device, timeline: bool) -> Result<ImportedImage, Error> {
	let desc = ExternalImageDesc {
		width: n(64),
		height: n(48),
		format: PixelFormat::Rgba8,
		memory: ExternalMemory::OpaqueFd {
			fd: null(),
			memory_type: 0,
			size: IMAGE_BYTES,
		},
		timeline: timeline.then(null),
	};
	// SAFETY: the driver reads no more of the handles than that they are open.
	unsafe { device.import(desc) }
}

/// A file of `size` bytes, which reports its size as a DMA-BUF does, and is gone once closed.
fn dma_buf(size: u64) -> File {
	use std::sync::atomic::{AtomicU32, Ordering};
	static NEXT: AtomicU32 = AtomicU32::new(0);
	let name = format!(
		"kodecs-vkvideo-{}-{}",
		std::process::id(),
		NEXT.fetch_add(1, Ordering::Relaxed)
	);
	let path = std::env::temp_dir().join(name);
	let file = File::options()
		.read(true)
		.write(true)
		.create_new(true)
		.open(&path)
		.unwrap();
	std::fs::remove_file(path).unwrap();
	file.set_len(size).unwrap();
	file
}

fn import_dma_buf(device: &Device, file: &File) -> Result<ImportedImage, Error> {
	let desc = ExternalImageDesc {
		width: n(64),
		height: n(16),
		format: PixelFormat::Bgra8,
		memory: ExternalMemory::DmaBuf {
			fd: file.try_clone().unwrap().into(),
			modifier: LINEAR,
			planes: vec![DmaBufPlane { offset: 0, stride: 256 }],
		},
		timeline: None,
	};
	// SAFETY: as in `import`.
	unsafe { device.import(desc) }
}

fn live(kind: &str) -> usize {
	state(|state| state.objects.values().filter(|object| object.kind == kind).count())
}

/// Fails the named call once, after it succeeds `after` times.
fn fail(name: &'static str, after: usize) {
	state(|state| state.fail = Some((name, after)));
}

fn log() -> Vec<Op> {
	state(|state| std::mem::take(&mut state.log))
}

fn encodes(log: &[Op]) -> Vec<(bool, (i32, Option<i32>))> {
	let encode = |op: &Op| match op {
		Op::Encode { idr, slots, .. } => Some((*idr, *slots)),
		_ => None,
	};
	log.iter().filter_map(encode).collect()
}

/// The queue family transfers of images, `from` and `to`.
fn transfers(log: &[Op]) -> Vec<(u32, u32)> {
	let transfer = |op: &Op| match op {
		Op::Barrier { families, layouts, .. } if families.0 != families.1 => {
			assert_eq!(*layouts, (vk::ImageLayout::GENERAL, vk::ImageLayout::GENERAL));
			Some(*families)
		}
		_ => None,
	};
	log.iter().filter_map(transfer).collect()
}

fn assert_lost(result: Result<impl std::fmt::Debug, Error>) {
	let code = vk::Result::ERROR_OUT_OF_DEVICE_MEMORY.as_raw();
	assert!(
		matches!(result, Err(Error::Vulkan { code: it, .. }) if it == code),
		"{result:?}"
	);
}

fn assert_invalid(result: Result<impl std::fmt::Debug, Error>) {
	assert!(matches!(result, Err(Error::InvalidFrame(_))), "{result:?}");
}

fn assert_unsupported(result: Result<impl std::fmt::Debug, Error>) {
	assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

/// The feedback is chained without writing to the profile, which other objects of a session share.
#[test]
fn a_query_leaves_its_profile_as_it_was() {
	for codec in [Codec::H264, Codec::H265] {
		let mock = Mock::new(headers(codec));
		let device = mock.open(codec).unwrap();
		let (session, _) = Session::new(&device.0, &small(codec), || Ok(())).unwrap();
		profile(codec, |profile| {
			// SAFETY: the profile and its chain live through this call.
			let chain = || unsafe { chain(std::ptr::from_ref(profile).cast()) };
			let before = chain();
			let query = session.query_for(profile).unwrap();
			assert_eq!(chain(), before);
			// SAFETY: nothing uses the query.
			unsafe { device.0.raw.destroy_query_pool(query, None) };
		});
	}
}

#[test]
fn cpu_frames_encode_in_order() {
	for codec in [Codec::H264, Codec::H265] {
		let (_mock, mut encoder) = encoder(codec);
		let applied = encoder.applied();
		assert_eq!((applied.coded_width, applied.coded_height), (64, 32));
		let headers = headers(codec);
		assert_eq!(encoder.parameter_sets(), headers);

		let pixels = pixels();
		let encode = |encoder: &mut Encoder, timestamp, keyframe| {
			let encoded = encoder.encode_nv12(frame(&pixels), timestamp, keyframe).unwrap();
			assert_eq!(encoded.timestamp, timestamp);
			(encoded.keyframe, encoded.payload)
		};
		let key = [&headers[..], &PICTURE].concat();
		assert_eq!(encode(&mut encoder, 7, false), (true, key.clone().into()));
		let log = self::log();
		assert_eq!(encodes(&log), [(true, (0, None))]);
		assert!(log.contains(&Op::Reset) && log.contains(&Op::Rate(500_000)));

		assert_eq!(encode(&mut encoder, 8, false), (false, PICTURE.to_vec().into()));
		let log = self::log();
		assert_eq!(encodes(&log), [(false, (1, Some(0)))]);
		assert!(!log.iter().any(|op| matches!(op, Op::Reset | Op::Rate(_))));

		encoder.set_bitrate(NonZeroU64::new(400_000).unwrap()).unwrap();
		assert_eq!(encode(&mut encoder, 9, true), (true, key.into()));
		let log = self::log();
		assert_eq!(encodes(&log), [(true, (0, None))]);
		assert!(!log.contains(&Op::Reset) && log.contains(&Op::Rate(400_000)));

		// The staging buffer held the frame, padded to the coded size.
		let copied = state(|state| state.copied.pop().unwrap());
		assert_eq!(copied.len(), CODED.0 * CODED.1 * 3 / 2);
		assert_eq!(copied[..VISIBLE.0], pixels[..VISIBLE.0]);
		assert_eq!(copied[CODED.0 - 1], pixels[VISIBLE.0 - 1]);
		assert_eq!(copied[copied.len() - 1], pixels[pixels.len() - 1]);
	}
}

#[test]
fn a_full_queue_refuses_frames_until_one_is_received() {
	let (_mock, mut encoder) = encoder(Codec::H264);
	assert!(encoder.receive().unwrap().is_none());
	submit(&mut encoder, 0).unwrap();
	submit(&mut encoder, 1).unwrap();
	assert!(matches!(submit(&mut encoder, 2), Err(Error::QueueFull)));
	let one = encoder.encode_nv12(frame(&pixels()), 2, false);
	assert!(matches!(one, Err(Error::QueueFull)));

	let timestamp = |frame: Option<EncodedFrame>| frame.map(|it| it.timestamp);
	assert_eq!(timestamp(encoder.receive().unwrap()), Some(0));
	submit(&mut encoder, 2).unwrap();
	// Flushed frames still take their places in the queue.
	encoder.flush().unwrap();
	assert!(matches!(submit(&mut encoder, 3), Err(Error::QueueFull)));
	assert_eq!(timestamp(encoder.receive().unwrap()), Some(1));
	assert_eq!(timestamp(encoder.receive().unwrap()), Some(2));
	assert_eq!(timestamp(encoder.receive().unwrap()), None);
	// The refused frames left no gap in the references.
	assert_eq!(
		encodes(&log()),
		[(true, (0, None)), (false, (1, Some(0))), (false, (0, Some(1)))]
	);
	// Dropping the encoder waits for this one.
	submit(&mut encoder, 3).unwrap();
}

#[test]
fn a_failed_picture_fails_every_later_one() {
	let status = vk::QueryResultStatusKHR::ERROR.as_raw();
	let size = (CODED.0 * CODED.1 * 3 + 65_536).next_multiple_of(256) as u32;
	let complete = vk::QueryResultStatusKHR::COMPLETE.as_raw() as u32;
	for feedback in [
		[0, 5, status as u32],
		// Nothing, and ranges past the buffer.
		[0, 0, complete],
		[size, 1, complete],
		[size - 4, 5, complete],
		[1, size, complete],
		[u32::MAX, u32::MAX, complete],
	] {
		let (_mock, mut encoder) = encoder(Codec::H264);
		submit(&mut encoder, 0).unwrap();
		submit(&mut encoder, 1).unwrap();
		state(|state| state.feedback = feedback);
		let failed = encoder.receive();
		if feedback[2] == complete {
			assert_unsupported(failed);
		} else {
			assert!(matches!(failed, Err(Error::EncodeStatus { status: it }) if it == status));
		}
		assert!(matches!(encoder.receive(), Err(Error::Failed)));
		assert!(matches!(encoder.flush(), Err(Error::Failed)));
		assert!(matches!(submit(&mut encoder, 2), Err(Error::Failed)));
	}
	// The last bytes of the buffer are still within it.
	let (_mock, mut encoder) = encoder(Codec::H264);
	state(|state| state.feedback = [size - 5, 5, complete]);
	let encoded = encoder.encode_nv12(frame(&pixels()), 0, false).unwrap();
	assert!(encoded.payload.ends_with(&PICTURE));
}

/// A frame whose fill was submitted but whose encode was not leaves the stream as it was.
#[test]
fn a_half_submitted_frame_can_be_retried() {
	let (_mock, mut encoder) = encoder(Codec::H264);
	for call in [("reset_fences", 0), ("queue_submit2", 0), ("queue_submit2", 1)] {
		fail(call.0, call.1);
		assert_lost(submit(&mut encoder, 0));
		assert!(encoder.receive().unwrap().is_none());
	}
	// The next frame reuses the job, waiting for the fill first.
	submit(&mut encoder, 1).unwrap();
	assert!(encoder.receive().unwrap().unwrap().keyframe);
	assert_eq!(encodes(&log()), [(true, (0, None))]);
	// Dropping the encoder waits for a fill as well.
	fail("queue_submit2", 1);
	assert_lost(submit(&mut encoder, 2));
}

/// An encoder keeps an imported image only while the GPU may read it.
#[test]
fn only_a_submitted_fill_pins_an_image() {
	let (_mock, mut encoder) = encoder(Codec::H264);
	let device = encoder.device().clone();
	let own = live("Image");
	for (call, after, pinned) in [
		("create_compute_pipelines", 0, false),
		("end_command_buffer", 0, false),
		("end_command_buffer", 1, false),
		("reset_fences", 0, false),
		("queue_submit2", 0, false),
		("queue_submit2", 1, true),
	] {
		let mut image = import(&device, false).unwrap();
		image.acquire(None).unwrap();
		fail(call, after);
		assert_lost(encoder.submit_imported(&image, 0, false));
		drop(image);
		assert_eq!(live("Image") - own, usize::from(pinned), "{call} {after}");
	}
	// Reusing the job lets go of it, and so does receiving.
	let mut image = import(&device, false).unwrap();
	image.acquire(None).unwrap();
	encoder.submit_imported(&image, 0, false).unwrap();
	assert_eq!(live("Image") - own, 1);
	drop(image);
	assert_eq!(live("Image") - own, 1);
	encoder.receive().unwrap().unwrap();
	assert_eq!(live("Image"), own);
}

#[test]
fn an_image_changes_hands_with_its_timeline() {
	let (_mock, mut encoder) = encoder(Codec::H264);
	let device = encoder.device().clone();
	let mut image = import(&device, true).unwrap();
	assert_eq!((image.width(), image.height()), (64, 48));

	// It starts as the producer's.
	assert_invalid(image.release(Some(1)));
	assert_invalid(encoder.submit_imported(&image, 0, false));
	image.wait_release().unwrap();
	assert_invalid(image.acquire(None));
	assert_invalid(image.acquire(Some(0)));

	image.acquire(Some(3)).unwrap();
	assert_invalid(image.acquire(Some(4)));
	encoder.submit_imported(&image, 0, false).unwrap();
	assert_invalid(image.release(None));
	assert_invalid(image.release(Some(3)));
	image.release(Some(4)).unwrap();
	assert_invalid(image.release(Some(5)));
	assert_invalid(encoder.submit_imported(&image, 0, false));
	image.wait_release().unwrap();
	// The conversion ran between the two transfers.
	let log = self::log();
	let external = vk::QUEUE_FAMILY_EXTERNAL;
	assert_eq!(transfers(&log), [(external, COMPUTE), (COMPUTE, external)]);
	assert!(log.contains(&Op::Convert));
	assert!(encoder.receive().unwrap().unwrap().keyframe);

	// Values never go back, and a failed handoff can be retried.
	assert_invalid(image.acquire(Some(4)));
	fail("queue_submit2", 0);
	assert_lost(image.acquire(Some(5)));
	image.acquire(Some(5)).unwrap();
	fail("queue_submit2", 0);
	assert_lost(image.release(Some(6)));
	image.release(Some(6)).unwrap();
	// Acquiring again waits for the release.
	fail("wait_for_fences", 0);
	assert_lost(image.acquire(Some(7)));
	image.acquire(Some(7)).unwrap();

	let points = state(|state| {
		let points = |it: &super::Submission| (it.queue, it.wait.map(|it| it.1), it.signal.map(|it| it.1));
		state.submissions.iter().map(points).collect::<Vec<_>>()
	});
	assert_eq!(
		points,
		[
			(COMPUTE, Some(3), None),
			(COMPUTE, None, Some(1)),
			(VIDEO, Some(1), None),
			(COMPUTE, None, Some(4)),
			(COMPUTE, Some(5), None),
			(COMPUTE, None, Some(6)),
			(COMPUTE, Some(7), None),
		]
	);
}

#[test]
fn an_image_without_a_timeline_waits_on_the_host() {
	let (_mock, mut encoder) = encoder(Codec::H264);
	let device = encoder.device().clone();
	let mut image = import(&device, false).unwrap();
	assert_invalid(image.acquire(Some(1)));
	for timestamp in 0..3 {
		let encoded = encoder.encode_external(&mut image, None, timestamp, false).unwrap();
		assert_eq!(encoded.keyframe, timestamp == 0);
	}
	let handoff = Timeline { ready: 2, complete: 2 };
	assert_invalid(encoder.encode_external(&mut image, Some(handoff), 3, false));

	// The image goes back even if encoding it fails.
	fail("queue_submit2", 2);
	assert_lost(encoder.encode_external(&mut image, None, 3, false));
	image.acquire(None).unwrap();

	let other = _mock.open(Codec::H264).unwrap();
	let mut image = import(&other, false).unwrap();
	image.acquire(None).unwrap();
	assert_invalid(encoder.submit_imported(&image, 4, false));
}

#[test]
fn a_dma_buf_import_leaves_its_position() {
	use std::io::Seek;
	let (_mock, mut encoder) = encoder(Codec::H265);
	let device = encoder.device().clone();
	let mut file = dma_buf(IMAGE_BYTES);
	let mut image = import_dma_buf(&device, &file).unwrap();
	assert_eq!(file.stream_position().unwrap(), 0);
	encoder.encode_external(&mut image, None, 0, false).unwrap();
	image.wait_release().unwrap();
	let foreign = vk::QUEUE_FAMILY_FOREIGN_EXT;
	assert_eq!(transfers(&log()), [(foreign, COMPUTE), (COMPUTE, foreign)]);

	assert_unsupported(import_dma_buf(&device, &dma_buf(IMAGE_BYTES - 1)));
}

/// Whichever call fails, setup and encoding report it, and what they made is destroyed.
#[test]
fn every_call_may_fail() {
	let run = |codec, fail_at| {
		let mock = Mock::new(headers(codec));
		state(|state| state.fail_at = fail_at);
		let device = mock.open(codec)?;
		let mut encoder = Encoder::new(&device, small(codec))?;
		encoder.encode_nv12(frame(&pixels()), 0, false)?;
		let mut image = import(&device, true)?;
		let handoff = Timeline { ready: 1, complete: 2 };
		encoder.encode_external(&mut image, Some(handoff), 1, false)?;
		let mut image = import_dma_buf(&device, &dma_buf(IMAGE_BYTES))?;
		encoder.encode_external(&mut image, None, 2, false)?;
		Ok::<_, Error>(state(|state| state.calls))
	};
	for codec in [Codec::H264, Codec::H265] {
		let calls = run(codec, None).unwrap();
		assert!(calls > 100, "{calls}");
		// Miri takes seconds for each.
		for call in (0..calls).step_by(if cfg!(miri) { 41 } else { 1 }) {
			assert_lost(run(codec, Some(call)));
		}
	}
}

#[test]
fn only_h265_requires_verified_transform_depths() {
	let changes: [fn(&mut super::State); 4] = [
		|state| state.vendor_id = 0x8086,
		|state| state.device_id = 0,
		|state| state.driver_id = vk::DriverId::AMD_PROPRIETARY,
		|state| state.driver_version -= 1,
	];
	for change in changes {
		let mock = Mock::new(headers(Codec::H264));
		state(change);
		assert_unsupported(mock.open(Codec::H265));
		assert_unsupported(mock.open_codecs(&[Codec::H264, Codec::H265]));
		let device = mock.open(Codec::H264).unwrap();
		assert_unsupported(Encoder::new(&device, small(Codec::H265)).map(|_| ()));
		Encoder::new(&device, small(Codec::H264)).unwrap();
	}
	// The firmware fixes the depths, so later drivers for the same GPU stay admitted.
	for (minor, patch) in [(3, 3), (4, 0)] {
		let mock = Mock::new(headers(Codec::H265));
		state(|state| state.driver_version = vk::make_api_version(0, 26, minor, patch));
		mock.open(Codec::H265).unwrap();
	}
}

#[test]
fn extreme_capabilities_are_refused() {
	let open = |codec, set: fn(&mut super::State)| {
		let mock = Mock::new(headers(codec));
		state(set);
		let device = mock.open(codec).unwrap();
		Encoder::new(&device, small(codec)).map(|encoder| encoder.applied().coded_width)
	};
	assert_eq!(open(Codec::H264, |_| {}).unwrap(), 64);
	assert_unsupported(open(Codec::H264, |state| state.granularity.width = u32::MAX));
	assert_unsupported(open(Codec::H264, |state| state.granularity.height = u32::MAX - 15));
	assert_unsupported(open(Codec::H265, |state| state.ctb_sizes = Default::default()));
}

/// Refuse the rounded size before creating a Vulkan session or allocating its buffers.
#[test]
fn bitstream_alignment_must_allow_host_readback() {
	let mock = Mock::new(headers(Codec::H264));
	let device = mock.open(Codec::H264).unwrap();
	let session = |alignment| {
		state(|state| state.alignment = alignment);
		Session::new(&device.0, &small(Codec::H264), || Ok(())).map(|_| ())
	};
	session(isize::MAX as u64).unwrap();
	fail("create_video_session", 0);
	assert_unsupported(session(isize::MAX as u64 + 1));
	assert_unsupported(session(u64::MAX));
	assert_lost(session(256));
}

/// A buffer larger than a slice can be is refused before it is mapped.
#[test]
fn a_mapping_fits_a_slice() {
	let mock = Mock::new(headers(Codec::H264));
	let device = mock.open(Codec::H264).unwrap();
	for size in [isize::MAX as u64 + 1, u64::MAX] {
		let info = vk::BufferCreateInfo::default()
			.size(size)
			.usage(vk::BufferUsageFlags::TRANSFER_SRC);
		let mut buffer = Buffer::new(&device.0, &info, &[vk::MemoryPropertyFlags::DEVICE_LOCAL]).unwrap();
		// SAFETY: neither gets as far as mapping the memory.
		unsafe {
			assert_unsupported(buffer.write(|_| ()));
			assert_unsupported(buffer.read(1, u64::MAX, |_| ()));
		}
	}
	assert!(state(|state| !state.objects.values().any(|object| {
		matches!(object.data, super::Data::Fence(Fence::Pending))
	})));
}

#[test]
fn decode_reuses_only_retired_slots() {
	for codec in [Codec::H264, Codec::H265] {
		for distinct in [true, false] {
			let mock = Mock::new(Vec::new());
			state(|s| {
				s.decode_status = distinct;
				s.vendor_id = 0; // The verified encoder list must not gate decode.
				if !distinct {
					s.decode_caps = vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE;
				}
			});
			let mut decoder = mock.decoder(codec).unwrap();
			for (i, n) in [0, 1, 2, 0].into_iter().enumerate() {
				let frames = decoder.decode(&fuzz::decode_unit(codec, n), i as u64 + 5).unwrap();
				assert_eq!(frames.len(), 1);
				let f = &frames[0];
				assert_eq!((f.width, f.height, f.timestamp), (38, 18, i as u64 + 5));
				assert_eq!(f.data.as_ref(), &[0x7b; 38 * 18 * 3 / 2]);
			}
			assert!(decoder.flush().is_empty());
			let actual: Vec<_> = state(|s| {
				s.log
					.iter()
					.filter_map(|op| match op {
						Op::Decode { slots, .. } => Some(slots.clone()),
						_ => None,
					})
					.collect()
			});
			assert_eq!(actual, [(0, vec![]), (1, vec![0]), (0, vec![1]), (0, vec![])]);
		}
	}
}

#[test]
fn decode_failure_drains_before_recovery() {
	for codec in [Codec::H264, Codec::H265] {
		let unit = fuzz::decode_unit(codec, 0);
		for failure in [
			("create_video_session_parameters", 0),
			("queue_submit2", 0),
			("queue_submit2", 1),
			("wait_for_fences", 0),
			("get_query_pool_results", 0),
			("map_memory", 1),
		] {
			let mock = Mock::new(Vec::new());
			let mut decoder = mock.decoder(codec).unwrap();
			state(|s| s.fail = Some(failure));
			assert!(
				matches!(decoder.decode(&unit, 0), Err(Error::Vulkan { .. })),
				"{failure:?}"
			);
			assert!(state(|s| s.submissions.iter().all(|sub| sub.done)));
			assert_eq!(decoder.decode(&unit, 1).unwrap()[0].timestamp, 1);
		}
	}
}

#[test]
fn decode_rejects_missing_capabilities_and_bad_data() {
	for codec in [Codec::H264, Codec::H265] {
		let mock = Mock::new(Vec::new());
		state(|s| s.decode_queue = false);
		assert!(matches!(mock.decoder(codec), Err(Error::Unsupported(reason)) if reason.contains("decode queue")));
		state(|s| {
			s.decode_queue = true;
			s.decode_caps = vk::VideoDecodeCapabilityFlagsKHR::empty();
		});
		assert!(matches!(mock.decoder(codec), Err(Error::Unsupported(reason)) if reason.contains("coincident")));
		state(|s| s.decode_caps = vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT);
		let mut decoder = mock.decoder(codec).unwrap();
		let idr = fuzz::decode_unit(codec, 0);
		assert!(decoder.decode(&[], 0).is_err());
		assert!(decoder.decode(&fuzz::decode_unit(codec, 1), 0).is_err());
		assert!(decoder.decode(&[idr.clone(), idr.clone()].concat(), 0).is_err());
		assert!(state(|s| s.submissions.is_empty()));
		state(|s| s.feedback[2] = vk::QueryResultStatusKHR::ERROR.as_raw() as u32);
		assert!(matches!(decoder.decode(&idr, 0), Err(Error::DecodeStatus { .. })));
		state(|s| s.alignment = isize::MAX as u64 + 1);
		assert!(matches!(decoder.decode(&idr, 0), Err(Error::Unsupported(reason)) if reason.contains("slice limit")));
	}
}

#[test]
fn decode_drains_submissions_even_on_device_loss() {
	for (lost, fail_idle) in [(0, false), (1, false), (0, true), (1, true)] {
		let mock = Mock::new(Vec::new());
		let mut decoder = mock.decoder(Codec::H264).unwrap();
		state(|s| {
			s.lost_submission = Some(lost);
			s.fail_idle = fail_idle;
		});
		let result = decoder.decode(&fuzz::decode_unit(Codec::H264, 0), 0);
		assert!(matches!(result, Err(Error::Vulkan { code, .. }) if code == vk::Result::ERROR_DEVICE_LOST.as_raw()));
		state(|s| {
			assert_eq!(s.submissions.len(), lost + 1);
			assert!(s.submissions.iter().all(|sub| sub.done));
		});
	}
}

#[test]
fn decode_skips_enhancement_layers_but_rejects_damaged_headers() {
	for (codec, extension, damaged) in [
		(Codec::H264, &[0x74, 0x80][..], &[0xe8, 0x80][..]), // MVC/SVC and a forbidden PPS bit
		(Codec::H265, &[68, 9, 0x80], &[68, 0, 0x80]),       // layer 1 PPS and a zero temporal_id_plus1
	] {
		let mock = Mock::new(Vec::new());
		let mut decoder = mock.decoder(codec).unwrap();
		let first = fuzz::decode_unit(codec, 0);
		let next = fuzz::decode_unit(codec, 1);
		let layered = [&first[..], &[0, 0, 1], extension].concat();
		assert_eq!(decoder.decode(&layered, 1).unwrap()[0].timestamp, 1);
		let broken = [&[0, 0, 1][..], damaged, &next].concat();
		assert!(matches!(decoder.decode(&broken, 2), Err(Error::Bitstream(_))));
		assert_eq!(state(|s| s.submissions.len()), 2);
	}
}

#[test]
fn avc_partition_a_is_never_submitted() {
	let mock = Mock::new(Vec::new());
	let mut decoder = mock.decoder(Codec::H264).unwrap();
	decoder.decode(&fuzz::decode_unit(Codec::H264, 0), 0).unwrap();
	let mut slice = fuzz::decode_unit(Codec::H264, 1);
	let header = slice.iter().position(|&b| b == 1).unwrap() + 1;
	slice[header] = (slice[header] & 0xe0) | 2;
	assert!(matches!(decoder.decode(&slice, 1), Err(Error::Unsupported(_))));
	assert_eq!(state(|s| s.submissions.len()), 2);
}

#[test]
fn hevc_main_excludes_eight_sample_coding_tree_blocks() {
	let mock = Mock::new(Vec::new());
	let mut decoder = mock.decoder(Codec::H265).unwrap();
	let tools = kodecs_h265::Tools {
		log2_ctb: 3,
		log2_max_tb: 3,
		depth_inter: 1,
		depth_intra: 1,
		..fuzz::TOOLS
	};
	let sps = kodecs_h265::SpsBuilder::new(30, tools)
		.resolution(64, 32, 38, 18)
		.build()
		.unwrap();
	let vps = kodecs_h265::VpsBuilder::new(30).build().unwrap();
	let pps = kodecs_h265::PpsBuilder::new(tools).build().unwrap();
	let idr = kodecs_h265::SliceHeaderBuilder::new(19, kodecs_h265::SliceType::I, tools)
		.build()
		.unwrap();
	let data = [vps.bytes(), sps.bytes(), pps.bytes(), idr.bytes(), &[0xc0]].concat();
	let error = decoder.decode(&data, 0).unwrap_err();
	assert!(
		matches!(&error, Error::Unsupported(reason) if reason.contains("CTB")),
		"{error}"
	);
	assert!(state(|s| s.submissions.is_empty()));
}

#[test]
fn hevc_sub_layer_non_reference_can_predict_a_higher_layer() {
	let mock = Mock::new(Vec::new());
	let codec = Codec::H265;
	let mut decoder = mock.decoder(codec).unwrap();
	let first = fuzz::decode_unit(codec, 0);
	let mut rest = first.as_slice();
	let mut data = Vec::new();
	// Add a second temporal sub-layer to the VPS and SPS. Their general
	// profile_tier_level takes 12 bytes. Both sub-layer present flags
	// and the remaining reserved bits are zero (H.265 7.3.3).
	for prefix in [4, 1] {
		let nal = kodecs_h264::split_annex_b(&mut rest, first.len()).unwrap().unwrap();
		let mut rbsp = kodecs_h264::unescape(&nal[2..], first.len()).unwrap();
		rbsp[if prefix == 4 { 1 } else { 0 }] |= 2;
		rbsp.splice(prefix + 12..prefix + 12, [0, 0]);
		data.extend_from_slice(&[0, 0, 1]);
		data.extend_from_slice(&nal[..2]);
		kodecs_h264::escape(&rbsp, &mut data);
	}
	data.extend_from_slice(rest);
	decoder.decode(&data, 0).unwrap();
	let mut lower = fuzz::decode_unit(codec, 1);
	lower[4] = 0; // TRAIL_N
	decoder.decode(&lower, 1).unwrap();
	let mut higher = fuzz::decode_unit(codec, 2);
	higher[5] = 2; // TemporalId = 1
	assert_eq!(decoder.decode(&higher, 2).unwrap()[0].timestamp, 2);
}

#[test]
fn hevc_sub_layer_non_reference_cannot_predict_its_own_layer() {
	let codec = Codec::H265;
	let mock = Mock::new(Vec::new());
	let mut decoder = mock.decoder(codec).unwrap();
	decoder.decode(&fuzz::decode_unit(codec, 0), 0).unwrap();
	let mut non_reference = fuzz::decode_unit(codec, 1);
	assert_eq!(non_reference[4], 2);
	non_reference[4] = 0; // TRAIL_R -> TRAIL_N, without changing the slice header.
	decoder.decode(&non_reference, 1).unwrap();
	let result = decoder.decode(&fuzz::decode_unit(codec, 2), 2);
	assert!(matches!(result, Err(Error::Bitstream(reason)) if reason.contains("temporal layer")));
	assert_eq!(state(|s| s.submissions.len()), 4);
}

#[test]
fn configurable_queue_depths_wrap_and_drain_on_drop() {
	use std::num::NonZeroUsize;

	for depth in [1usize, 2, 3, 4, 8] {
		let mock = Mock::new(headers(Codec::H264));
		let device = mock.open(Codec::H264).unwrap();
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(depth).unwrap());
		let mut encoder = Encoder::new(&device, cfg).unwrap();
		assert_eq!(encoder.config().queue_depth.get(), depth);

		// Fill the queue, verify QueueFull, wrap through 3 full cycles.
		let mut next_ts = 0u64;
		let mut expected_rx = 0u64;
		for _ in 0..depth {
			submit(&mut encoder, next_ts).unwrap();
			next_ts += 1;
		}
		assert!(matches!(submit(&mut encoder, next_ts), Err(Error::QueueFull)));
		for _ in 0..depth * 2 {
			let frame = encoder.receive().unwrap().unwrap();
			assert_eq!(frame.timestamp, expected_rx);
			assert_eq!(frame.keyframe, expected_rx == 0);
			expected_rx += 1;
			submit(&mut encoder, next_ts).unwrap();
			next_ts += 1;
			assert!(matches!(submit(&mut encoder, next_ts), Err(Error::QueueFull)));
		}
		// Flush all pending into ready, verify QueueFull still holds while ready is full.
		encoder.flush().unwrap();
		assert!(matches!(submit(&mut encoder, next_ts), Err(Error::QueueFull)));
		while let Some(frame) = encoder.receive().unwrap() {
			assert_eq!(frame.timestamp, expected_rx);
			expected_rx += 1;
		}
		assert_eq!(expected_rx, next_ts);

		// Leave the queue full on Drop: Mock::drop asserts every fence was waited and every object destroyed.
		for _ in 0..depth {
			submit(&mut encoder, next_ts).unwrap();
			next_ts += 1;
		}
		drop(encoder);
	}
}

#[test]
fn mid_queue_failures_at_depth_four_sync_and_leak_nothing() {
	use std::num::NonZeroUsize;

	// 1. Half-submitted fill in the middle of a depth-4 queue (slots 0, 1 pending, slot 2 fails video submit):
	//    imported image stays pinned until retry or Drop, earlier slots stay readable, Drop drains all 3.
	{
		let mock = Mock::new(headers(Codec::H264));
		let device = mock.open(Codec::H264).unwrap();
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		let mut encoder = Encoder::new(&device, cfg).unwrap();
		submit(&mut encoder, 0).unwrap();
		submit(&mut encoder, 1).unwrap();
		let mut image = import(&device, false).unwrap();
		image.acquire(None).unwrap();
		fail("queue_submit2", 1);
		assert_lost(encoder.submit_imported(&image, 2, false));
		drop(image);
		// Receive slot 0, then retry slot 2 (which waits for the filled timeline and releases the image),
		// then fill slot 3 and drop with 3 jobs in flight.
		assert_eq!(encoder.receive().unwrap().unwrap().timestamp, 0);
		submit(&mut encoder, 2).unwrap();
		submit(&mut encoder, 3).unwrap();
		submit(&mut encoder, 4).unwrap();
		assert!(matches!(submit(&mut encoder, 5), Err(Error::QueueFull)));
		drop(encoder);
	}

	// 2. Mid-queue failure during flush on slot 2 of 4: completed prefix (0, 1) remains receivable,
	//    further receives return Error::Failed, and Drop drains remaining pending slots (2, 3).
	for fail_wait in [true, false] {
		let mock = Mock::new(headers(Codec::H264));
		let device = mock.open(Codec::H264).unwrap();
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		let mut encoder = Encoder::new(&device, cfg).unwrap();
		for ts in 0..4 {
			submit(&mut encoder, ts).unwrap();
		}
		if fail_wait {
			fail("wait_for_fences", 2);
		} else {
			fail("get_query_pool_results", 2);
		}
		assert_lost(encoder.flush());
		assert_eq!(encoder.receive().unwrap().unwrap().timestamp, 0);
		assert_eq!(encoder.receive().unwrap().unwrap().timestamp, 1);
		assert!(matches!(encoder.receive(), Err(Error::Failed)));
		assert!(matches!(submit(&mut encoder, 4), Err(Error::Failed)));
		drop(encoder);
	}

	// 3. Failure while allocating job 3 of 4 in Encoder::new cleanly destroys partial jobs and session.
	{
		let mock = Mock::new(headers(Codec::H264));
		let device = mock.open(Codec::H264).unwrap();
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		// Session allocates 2 memories (session + DPB); each job allocates 2 memories (input + output).
		// Failing the 7th allocate_memory hits job 3 after jobs 0, 1, 2 were created.
		fail("allocate_memory", 6);
		assert_lost(Encoder::new(&device, cfg));
	}
}

#[test]
fn bad_queue_depth_fails_before_any_vulkan_allocation() {
	use std::num::NonZeroUsize;

	// 1. Exceeding driver max_memory_allocation_count fails before creating VideoSession or Memory.
	{
		let mock = Mock::new(headers(Codec::H264));
		state(|s| s.max_memory_allocation_count = 11); // allows at most 3 jobs
		let device = mock.open(Codec::H264).unwrap();
		let before = state(|s| s.objects.len());
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		assert_unsupported(Encoder::new(&device, cfg));
		assert_eq!(
			state(|s| s.objects.len()),
			before,
			"allocated Vulkan objects on refusal"
		);
		// Depth 3 fits cleanly.
		let ok_cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(3).unwrap());
		Encoder::new(&device, ok_cfg).unwrap();
	}

	// 2. Exceeding device-local heap fails before creating VideoSession or Memory.
	{
		let mock = Mock::new(headers(Codec::H264));
		// Coded 64x32 NV12 = 3072 bytes; 5 surfaces (depth 3 + 2 DPB) = 15360 bytes.
		state(|s| s.device_local_heap = 3072 * 5);
		let device = mock.open(Codec::H264).unwrap();
		let before = state(|s| s.objects.len());
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		assert_unsupported(Encoder::new(&device, cfg));
		assert_eq!(
			state(|s| s.objects.len()),
			before,
			"allocated Vulkan objects on refusal"
		);
		let ok_cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(3).unwrap());
		Encoder::new(&device, ok_cfg).unwrap();
	}

	// 3. Exceeding host-visible heap fails before creating VideoSession or Memory.
	{
		let mock = Mock::new(headers(Codec::H264));
		let bitstream = ((CODED.0 * CODED.1 * 3 + 65_536) as u64).next_multiple_of(256);
		state(|s| s.host_visible_heap = bitstream * 3);
		let device = mock.open(Codec::H264).unwrap();
		let before = state(|s| s.objects.len());
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(4).unwrap());
		assert_unsupported(Encoder::new(&device, cfg));
		assert_eq!(
			state(|s| s.objects.len()),
			before,
			"allocated Vulkan objects on refusal"
		);
		let ok_cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::new(3).unwrap());
		Encoder::new(&device, ok_cfg).unwrap();
	}

	// 4. Host Vec allocation overflow (NonZeroUsize::MAX with driver caps disabled) fails with Error::Allocation
	//    before creating VideoSession or Memory.
	{
		let mock = Mock::new(headers(Codec::H264));
		state(|s| {
			s.max_memory_allocation_count = 0;
			s.device_local_heap = 0;
			s.host_visible_heap = 0;
		});
		let device = mock.open(Codec::H264).unwrap();
		let before = state(|s| s.objects.len());
		let cfg = small(Codec::H264).with_queue_depth(NonZeroUsize::MAX);
		assert!(matches!(Encoder::new(&device, cfg), Err(Error::Allocation(_))));
		assert_eq!(state(|s| s.objects.len()), before, "allocated Vulkan objects on OOM");
	}
}
