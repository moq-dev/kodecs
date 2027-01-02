use super::{
	mock::{API, calls, driver},
	session::{Failure, Session},
	*,
};
use crate::{
	cuda::{Buffers, mock::Mock},
	sys::nvEncodeAPI::{
		NV_ENC_AV1_PROFILE_MAIN_GUID, NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID,
		NVENCSTATUS,
	},
};
use std::{num::NonZeroUsize, sync::Mutex};

const SIZE: Size = Size::new(4, 2);

fn config() -> Config {
	let rate = Rate::Constant {
		bitrate: NonZeroU32::new(1_000_000).unwrap(),
		buffer: NonZeroU32::new(100_000).unwrap(),
	};
	Config::new(
		Codec::H264(Profile::High),
		SIZE,
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT601,
	)
}

/// Open an encoder on a new driver, forgetting the calls that took.
fn open(device: &Arc<Mock>) -> Encoder {
	open_ring(device, 1)
}

/// Open an encoder that queues `depth` pictures on a new driver, forgetting the calls that took.
fn open_ring(device: &Arc<Mock>, depth: usize) -> Encoder {
	driver(|driver| driver.reset());
	let mut config = config();
	config.queue_depth = NonZeroUsize::new(depth).unwrap();
	let encoder = Encoder::with_driver(&API, device.shared(), &config).unwrap();
	calls();
	encoder
}

fn buffer(device: &Arc<Mock>) -> Arc<cuda::Buffer> {
	Arc::new(device.wrap(SIZE, 4, vec![0; 12]))
}

/// Encode one picture from start to finish, returning its bytes and whether it is a keyframe.
fn encode(encoder: &mut Encoder, input: &Arc<cuda::Buffer>, force: Force) -> Result<(Vec<u8>, bool), Error> {
	encoder.submit(input.clone(), force)?;
	let mut data = Vec::new();
	let encoded = encoder.receive(&mut data)?.expect("a picture was submitted");
	assert!(Arc::ptr_eq(&encoded.input, input));
	Ok((data, encoded.keyframe))
}

fn fail(call: &'static str, status: NVENCSTATUS) {
	driver(|driver| driver.fail.push((call, status)));
}

const GENERIC: NVENCSTATUS = NVENCSTATUS::NV_ENC_ERR_GENERIC;

/// Receiving a picture waits for it and frees its input, and dropping the encoder flushes,
/// releases, and destroys, in that order.
#[test]
fn a_picture_comes_back_with_its_input() {
	let device = Mock::new();
	driver(|driver| *driver = Default::default());
	let mut encoder = Encoder::with_driver(&API, device.shared(), &config()).unwrap();
	assert_eq!(
		calls(),
		[
			"open",
			"guid_count",
			"guids",
			"profile_count",
			"profiles",
			"caps",
			"caps",
			"caps",
			"caps",
			"preset",
			"initialize",
			"create_output"
		]
	);
	driver(|driver| {
		let (params, _) = &driver.settings[0];
		assert_eq!((params.encodeWidth, params.encodeHeight), (4, 2));
		assert_eq!((params.darWidth, params.darHeight), (0, 0));
		assert_eq!((params.frameRateNum, params.frameRateDen), (30, 1));
		assert_eq!(params.enablePTD, 1);
	});

	let input = buffer(&device);
	assert_eq!(
		encode(&mut encoder, &input, Force::None).unwrap(),
		(vec![1, 2, 3], false)
	);
	assert_eq!(calls(), ["register", "map", "encode", "lock", "unlock", "unmap"]);

	driver(|driver| driver.picture = (Some(vec![4]), NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR));
	assert_eq!(encode(&mut encoder, &input, Force::Idr).unwrap(), (vec![4], true));
	assert_eq!(calls(), ["map", "encode", "lock", "unlock", "unmap"]);
	assert_eq!(
		driver(|driver| driver.flags.clone()),
		[0, NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0]
	);

	drop((encoder, input));
	assert_eq!(calls(), ["eos", "unregister", "destroy_output", "destroy_encoder"]);
	assert_eq!(device.live(), 0);
}

/// The queue takes as many pictures as it was opened for and returns them in order, each appended
/// to the caller's vector with the input it came from.
#[test]
fn a_queue_returns_pictures_in_order() {
	let device = Mock::new();
	let mut encoder = open_ring(&device, 3);
	let inputs = [(); 4].map(|()| buffer(&device));
	let mut out = vec![9];
	assert!(encoder.receive(&mut out).unwrap().is_none());
	for round in 0..3 {
		for input in &inputs[..3] {
			assert!(!encoder.is_full());
			encoder.submit(input.clone(), Force::None).unwrap();
		}
		assert!(encoder.is_full());

		// A picture refused for want of room reaches nothing, and neither its share nor force stays.
		let calls_before = driver(|driver| driver.calls.len());
		let refused = encoder.submit(inputs[3].clone(), Force::Idr);
		assert!(matches!(refused, Err(Error::QueueFull)), "{refused:?}");
		assert_eq!(driver(|driver| driver.calls.len()), calls_before);
		assert_eq!(Arc::strong_count(&inputs[3]), 1);

		for (index, input) in inputs[..3].iter().enumerate() {
			driver(|driver| driver.picture.0 = Some(vec![round * 3 + index as u8]));
			let encoded = encoder.receive(&mut out).unwrap().unwrap();
			assert!(Arc::ptr_eq(&encoded.input, input));
			assert_eq!(Arc::strong_count(input), 2, "only the caller's and the returned share");
		}
		assert!(encoder.receive(&mut out).unwrap().is_none());
	}
	assert_eq!(out, [9, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
	assert_eq!(driver(|driver| driver.flags.clone()), [0; 9]);
	drop((encoder, inputs));
	assert_eq!(device.live(), 0);
}

/// A buffer the queue holds is still mapped, so it is refused until it comes back.
#[test]
fn a_queued_buffer_is_refused() {
	let device = Mock::new();
	let mut encoder = open_ring(&device, 2);
	let input = buffer(&device);
	encoder.submit(input.clone(), Force::None).unwrap();
	calls();
	let refused = encoder.submit(input.clone(), Force::None);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty());
	encoder.receive(&mut Vec::new()).unwrap().unwrap();
	encode(&mut encoder, &input, Force::None).unwrap();
}

/// Sub-frame writes would prevent the driver from splitting an H.265 picture across engines.
#[test]
fn a_deeper_queue_keeps_whole_picture_output() {
	driver(|driver| driver.reset());
	let mut config = config();
	config.codec = Codec::H265;
	config.queue_depth = NonZeroUsize::new(3).unwrap();
	let mut encoder = Encoder::with_driver(&API, Mock::new().shared(), &config).unwrap();
	encoder.set_bitrate(NonZeroU32::new(500_000).unwrap()).unwrap();
	driver(|driver| {
		// Only the four picture size limits.
		assert_eq!(driver.queried, [NV_ENC_CODEC_HEVC_GUID; 4]);
		assert_eq!(driver.settings.len(), 2);
		for (params, _) in &driver.settings {
			assert_eq!(params.enableSubFrameWrite(), 0);
		}
	});
}

/// A flush waits for every picture, leaves them to be received, and the encoder goes on.
#[test]
fn a_flushed_encoder_goes_on() {
	let device = Mock::new();
	let mut encoder = open_ring(&device, 2);
	let inputs = [buffer(&device), buffer(&device)];
	encoder.flush().unwrap();
	assert!(calls().is_empty());
	for _ in 0..2 {
		for input in &inputs {
			encoder.submit(input.clone(), Force::None).unwrap();
		}
		calls();
		for _ in 0..2 {
			encoder.flush().unwrap();
		}
		assert_eq!(calls(), ["lock", "unlock", "unmap"].repeat(2));
		assert!(encoder.is_full());
		let mut out = Vec::new();
		for input in &inputs {
			let encoded = encoder.receive(&mut out).unwrap().unwrap();
			assert!(Arc::ptr_eq(&encoded.input, input));
		}
		assert_eq!(out, [1, 2, 3, 1, 2, 3]);
		assert!(encoder.receive(&mut out).unwrap().is_none());
		assert!(calls().is_empty());
	}
	drop((encoder, inputs));
	assert_eq!(device.live(), 0);
}

/// The pictures before one a flush loses are still there, and the ones after it are lost too.
#[test]
fn leaks_on_a_failed_flush_and_keeps_finished_pictures() {
	let device = Mock::new();
	let mut encoder = open_ring(&device, 3);
	let inputs = [(); 3].map(|()| buffer(&device));
	for input in &inputs {
		encoder.submit(input.clone(), Force::None).unwrap();
	}
	calls();
	// The second picture's.
	driver(|driver| driver.fail_after = Some((1, "lock", GENERIC)));
	assert!(matches!(encoder.flush(), Err(Error::Ended { .. })));
	assert_eq!(calls(), ["lock", "unlock", "unmap", "lock"]);

	let mut out = Vec::new();
	let encoded = encoder.receive(&mut out).unwrap().unwrap();
	assert!(Arc::ptr_eq(&encoded.input, &inputs[0]));
	assert_eq!(out, [1, 2, 3]);
	assert!(matches!(encoder.receive(&mut out), Err(Error::Ended { .. })));
	assert!(matches!(encoder.flush(), Err(Error::Ended { .. })));

	drop((encoder, encoded));
	assert_eq!(calls(), ["eos", "unregister", "destroy_encoder"]);
	for (input, usable) in inputs.iter().zip([true, false, false]) {
		assert_eq!(input.address().is_ok(), usable);
	}
	drop(inputs);
	assert_eq!(device.live(), 2, "the lost pictures' inputs");
}

/// Dropping an encoder waits for its pictures, even if the driver would not end the stream.
#[test]
fn dropping_an_encoder_finishes_its_pictures() {
	for fails in [false, true] {
		let device = Mock::new();
		let mut encoder = open_ring(&device, 2);
		for _ in 0..2 {
			encoder.submit(buffer(&device), Force::None).unwrap();
		}
		calls();
		if fails {
			fail("eos", GENERIC);
		}
		drop(encoder);
		let mut expected = vec!["eos"];
		expected.extend(["lock", "unlock", "unmap"].repeat(2));
		expected.extend([
			"unregister",
			"unregister",
			"destroy_output",
			"destroy_output",
			"destroy_encoder",
		]);
		assert_eq!(calls(), expected);
		assert_eq!(device.live(), 0);
	}
}

/// A copy still queued into the input is ordered before the encode, on the stream NVENC orders after,
/// rather than waited for here. A wait that cannot be queued retires the input.
#[test]
fn leaks_an_input_only_when_its_copy_cannot_be_ordered() {
	let device = Mock::new();
	let mut encoder = open(&device);
	let pending = || {
		let host = cuda::Pinned::with_device(device.shared(), Size::new(4, 2)).unwrap();
		let mut input = Arc::into_inner(buffer(&device)).unwrap();
		input.upload_pinned(&host).unwrap();
		(host, Arc::new(input))
	};
	let (host, input) = pending();
	cuda::lock(&device.memory).ordered.clear();
	// Nor would it succeed, had it waited here.
	cuda::lock(&device.memory).fail.push("synchronize_event");
	encoder.submit(input.clone(), Force::None).unwrap();
	assert_eq!(cuda::lock(&device.memory).ordered, [cuda::Stream::DEFAULT.addr()]);
	cuda::lock(&device.memory).fail.clear();
	encoder.receive(&mut Vec::new()).unwrap().unwrap();
	drop((host, input));

	let (host, input) = pending();
	cuda::lock(&device.memory).fail.push("wait_event");
	calls();
	let refused = encoder.submit(input.clone(), Force::None);
	assert!(
		matches!(refused, Err(Error::Cuda(cuda::Error::Call { call: "wait_event", .. }))),
		"{refused:?}"
	);
	assert!(calls().is_empty());
	assert!(input.address().is_err());
	encode(&mut encoder, &buffer(&device), Force::None).unwrap();
	drop((encoder, host, input));
	assert_eq!(device.live(), 1);
}

/// An empty output may come at a null address, and a picture type newer than the headers is no
/// keyframe.
#[test]
fn unusual_pictures_come_back() {
	let device = Mock::new();
	let mut encoder = open(&device);
	driver(|driver| driver.picture = (Some(Vec::new()), NV_ENC_PIC_TYPE(0x7fff_0000)));
	let encoded = encode(&mut encoder, &buffer(&device), Force::None).unwrap();
	assert_eq!(encoded, (Vec::new(), false));
}

/// The driver is told the encoder's width of the whole buffer, whose rows locate its chroma.
#[test]
fn a_larger_buffer_registers_its_own_rows() {
	let device = Mock::new();
	// Without what other tests on this thread leaked.
	driver(|driver| *driver = Default::default());
	let mut encoder = open(&device);
	let input = Arc::new(device.wrap(Size::new(6, 4), 8, vec![0; 8 * 6]));
	encode(&mut encoder, &input, Force::None).unwrap();
	driver(|driver| {
		let inputs: Vec<_> = driver.inputs.values().collect();
		assert_eq!(inputs, [&((input.address().unwrap(), 4, 4, 8), false)]);
	});
}

/// Recycled memory registers once however many buffers use it, and lets go once none can.
#[test]
fn a_registration_lasts_as_long_as_its_memory() {
	let device = Mock::new();
	let mut encoder = open(&device);
	let pool = Buffers::new(&device.shared(), SIZE, 2).unwrap();
	for _ in 0..3 {
		encode(&mut encoder, &Arc::new(pool.alloc().unwrap()), Force::None).unwrap();
	}
	assert_eq!(calls().iter().filter(|call| **call == "register").count(), 1);

	drop(pool);
	assert_eq!(device.live(), 1, "freed memory that is still registered");
	let wrapped = buffer(&device);
	encode(&mut encoder, &wrapped, Force::None).unwrap();
	assert_eq!(calls()[..2], ["unregister", "register"]);
	assert_eq!(device.live(), 1, "only the wrapped buffer");

	// Memory of the same address and shape is still other memory.
	drop(wrapped);
	encode(&mut encoder, &buffer(&device), Force::None).unwrap();
	assert_eq!(calls()[..2], ["unregister", "register"]);
}

/// Encoders that share an input, such as a ladder of bitrates, don't keep it alive for each other.
#[test]
fn encoders_release_a_shared_input() {
	let device = Mock::new();
	let mut encoders = [open(&device), open(&device)];
	let (shared, next) = (buffer(&device), buffer(&device));
	for encoder in &mut encoders {
		encode(encoder, &shared, Force::None).unwrap();
	}
	drop(shared);
	for encoder in &mut encoders {
		assert_eq!(device.live(), 2);
		encode(encoder, &next, Force::None).unwrap();
	}
	assert_eq!(device.live(), 1);
}

/// A picture the driver does not take leaves its input free and the encoder working.
#[test]
fn a_refused_picture_can_be_tried_again() {
	let device = Mock::new();
	let mut encoder = open(&device);
	let input = buffer(&device);
	for (call, status, reason) in [
		(
			"register",
			NVENCSTATUS::NV_ENC_ERR_RESOURCE_REGISTER_FAILED,
			"NvEncRegisterResource",
		),
		("map", NVENCSTATUS::NV_ENC_ERR_MAP_FAILED, "NvEncMapInputResource"),
		("encode", NVENCSTATUS::NV_ENC_ERR_ENCODER_BUSY, "NvEncEncodePicture"),
	] {
		fail(call, status);
		match encode(&mut encoder, &input, Force::None) {
			Err(Error::Call { call, .. }) => assert_eq!(call, reason),
			other => panic!("{other:?}"),
		}
		encode(&mut encoder, &input, Force::None).unwrap();
	}
	drop((encoder, input));
	assert_eq!(device.live(), 0);
}

/// The driver may go on using the buffers of a picture that failed after it was accepted, so they
/// leak, and nothing follows. The rest is still released, and the session destroyed.
#[test]
fn leaks_on_a_lost_picture_and_ends_the_encoder() {
	let need_more = NVENCSTATUS::NV_ENC_ERR_NEED_MORE_INPUT;
	for (call, status) in [
		("encode", need_more),
		("lock", GENERIC),
		("unlock", GENERIC),
		("unmap", GENERIC),
		("null", GENERIC),
	] {
		let device = Mock::new();
		let mut encoder = open(&device);
		let (other, input) = (buffer(&device), buffer(&device));
		encode(&mut encoder, &other, Force::None).unwrap();
		calls();
		match call {
			"null" => driver(|driver| driver.picture.0 = None),
			_ => fail(call, status),
		}
		let ended = encode(&mut encoder, &input, Force::None).unwrap_err();
		assert!(matches!(ended, Error::Ended { .. }), "{call}: {ended:?}");
		assert_eq!(calls().contains(&"unlock"), matches!(call, "unlock" | "unmap" | "null"));

		for later in [
			encode(&mut encoder, &other, Force::None).map(drop),
			encoder.set_bitrate(NonZeroU32::new(500_000).unwrap()),
		] {
			assert_eq!(later.unwrap_err().to_string(), ended.to_string());
		}
		assert!(calls().is_empty(), "{call}: used an ended session");

		drop(encoder);
		assert_eq!(calls(), ["eos", "unregister", "destroy_encoder"], "{call}");
		drop((other, input));
		assert_eq!(device.live(), 1, "{call}: freed memory the driver may still read");
	}
}

/// Nothing touches a lost picture's input again, since the driver may still read it: not a copy, not
/// another encoder, and not the decoder whose pool the buffer came from.
#[test]
fn leaks_on_a_lost_picture_and_retires_its_input() {
	let device = Mock::new();
	let pool = Buffers::new(&device.shared(), SIZE, 2).unwrap();
	let (mut other, input) = (Arc::new(pool.alloc().unwrap()), Arc::new(pool.alloc().unwrap()));
	let (kept, lost) = (other.address().unwrap(), input.address().unwrap());
	let (mut encoder, mut next) = (open(&device), open(&device));
	encode(&mut encoder, &other, Force::None).unwrap();
	fail("lock", GENERIC);
	assert!(matches!(
		encode(&mut encoder, &input, Force::None),
		Err(Error::Ended { .. })
	));

	// Nothing can write to it either, since the lost picture keeps a share.
	let mut input = input;
	assert!(Arc::get_mut(&mut input).is_none());
	for refused in [
		Arc::get_mut(&mut other).unwrap().copy_from(&input),
		input.download(&mut Vec::new()),
		input.address().map(drop),
	] {
		assert!(matches!(refused, Err(cuda::Error::Invalid(_))), "{refused:?}");
	}
	calls();
	let refused = encode(&mut next, &input, Force::None);
	assert!(
		matches!(refused, Err(Error::Cuda(cuda::Error::Invalid(_)))),
		"{refused:?}"
	);
	assert!(calls().is_empty(), "gave the driver a retired input");

	// The encoder's other inputs are as usable as ever.
	Arc::get_mut(&mut other).unwrap().upload(&[0; 12]).unwrap();
	encode(&mut next, &other, Force::None).unwrap();

	drop((other, input));
	let recycled = [pool.alloc().unwrap(), pool.alloc().unwrap()].map(|buffer| buffer.address().unwrap());
	assert!(recycled.contains(&kept), "a buffer still in use was not recycled");
	assert!(!recycled.contains(&lost), "recycled memory the driver may still read");

	drop((encoder, next, pool));
	assert_eq!(device.live(), 1, "only the retired memory");
}

/// Memory the driver would not unregister may still be in use, so it leaks.
#[test]
fn leaks_memory_on_a_failed_unregister() {
	let device = Mock::new();
	let mut encoder = open(&device);
	encode(&mut encoder, &buffer(&device), Force::None).unwrap();
	fail("unregister", GENERIC);
	drop(encoder);
	assert_eq!(calls().last(), Some(&"destroy_encoder"));
	assert_eq!(device.live(), 1);
}

/// A buffer the driver would read past the end of, misread, or not reach never gets to it.
#[test]
fn unreadable_buffers_are_refused() {
	let (device, other) = (Mock::new(), Mock::other());
	let mut encoder = open(&device);
	for (input, reason) in [
		(other.wrap(SIZE, 4, vec![0; 12]), "context"),
		(device.wrap(Size::new(2, 2), 4, vec![0; 12]), "2x2"),
		(device.wrap(SIZE, 6, vec![0; 18]), "four"),
	] {
		match encoder.submit(Arc::new(input), Force::None) {
			Err(Error::Invalid(message)) => assert!(message.contains(reason), "{message}"),
			other => panic!("{other:?}"),
		}
	}
	let mut tall = config();
	tall.size = Size::new(4, 4);
	let mut encoder = Encoder::with_driver(&API, device.shared(), &tall).unwrap();
	calls();
	let refused = encode(&mut encoder, &buffer(&device), Force::None);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty());
}

/// Each change scales from the opening rate, so a round trip lands back on it exactly.
#[test]
fn set_bitrate_does_not_drift() {
	let mut encoder = open(&Mock::new());
	for bitrate in [333_333, 1_000_000, 333_333, 1_000_000].map(|value| NonZeroU32::new(value).unwrap()) {
		encoder.set_bitrate(bitrate).unwrap();
	}
	assert!(NonZeroU32::new(0).is_none());
	let rates: Vec<_> = driver(|driver| std::mem::take(&mut driver.settings))
		.iter()
		.map(|(params, settings)| {
			assert_eq!((params.encodeWidth, settings.frameIntervalP), (4, 1));
			let rc = settings.rcParams;
			(rc.averageBitRate, rc.vbvBufferSize, rc.vbvInitialDelay)
		})
		.collect();
	let (low, high) = ((333_333, 33_333, 33_333), (1_000_000, 100_000, 100_000));
	assert_eq!(rates, [high, low, high, low, high]);

	fail("reconfigure", NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM);
	let error = encoder.set_bitrate(NonZeroU32::new(500_000).unwrap()).unwrap_err();
	assert_eq!(
		error.to_string(),
		"NvEncReconfigureEncoder: UnsupportedParam: the driver's reason"
	);
	encoder.set_bitrate(NonZeroU32::new(500_000).unwrap()).unwrap();
}

/// Open a 200x100 encoder on a GPU with these limits.
fn open_within(codec: Codec, caps: [i32; 4]) -> Result<Encoder, Error> {
	driver(|driver| {
		*driver = Default::default();
		driver.caps = [
			NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN,
			NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN,
			NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MAX,
			NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MAX,
		]
		.into_iter()
		.zip(caps)
		.collect();
	});
	let mut config = config();
	(config.codec, config.size) = (codec, Size::new(200, 100));
	Encoder::with_driver(&API, Mock::new().shared(), &config)
}

#[test]
fn a_size_the_gpu_cannot_encode_is_refused_by_its_limit() {
	for caps in [[200, 100, 200, 100], [0; 4], [-1; 4]] {
		open_within(Codec::H265, caps).unwrap();
	}
	for (codec, guid) in [
		(Codec::H264(Profile::High), NV_ENC_CODEC_H264_GUID),
		(Codec::H265, NV_ENC_CODEC_HEVC_GUID),
		(Codec::Av1, NV_ENC_CODEC_AV1_GUID),
	] {
		for (caps, expected) in [
			([201, 49, 4096, 4096], Size::new(202, 50)),
			([144, 101, 4096, 4096], Size::new(144, 102)),
		] {
			let error = open_within(codec, caps).unwrap_err();
			assert!(matches!(error, Error::BelowMinimum { minimum, .. } if minimum == expected));
			let message = format!("a 200x100 picture is below this GPU's {codec} minimum of {expected}");
			assert_eq!(error.to_string(), message);
			assert_eq!(driver(|driver| driver.queried.clone()), [guid; 4]);
			assert_eq!(calls().last(), Some(&"destroy_encoder"));
		}
	}
	// Above the maximum too, so growing to the minimum would not help.
	for caps in [[145, 49, 199, 4096], [145, 101, 199, 4096], [145, 49, 4096, 99]] {
		let error = open_within(Codec::H265, caps).unwrap_err();
		assert!(
			matches!(&error, Error::Unsupported(reason) if reason.contains("maximum")),
			"{error}"
		);
	}
}

/// Whatever fails while opening is named, and leaves no session behind.
#[test]
fn a_failed_open_destroys_the_session() {
	for (call, status, expected) in [
		("open", GENERIC, "NvEncOpenEncodeSessionEx: Generic"),
		(
			"guid_count",
			GENERIC,
			"NvEncGetEncodeGUIDCount: Generic: the driver's reason",
		),
		("guids", GENERIC, "NvEncGetEncodeGUIDs: Generic: the driver's reason"),
		(
			"profile_count",
			NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM,
			"unsupported: this GPU does not encode H.264",
		),
		(
			"profile_count",
			NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM,
			"unsupported: this GPU does not encode H.264",
		),
		(
			"profile_count",
			GENERIC,
			"NvEncGetEncodeProfileGUIDCount: Generic: the driver's reason",
		),
		(
			"profiles",
			GENERIC,
			"NvEncGetEncodeProfileGUIDs: Generic: the driver's reason",
		),
		(
			"caps",
			NVENCSTATUS::NV_ENC_ERR_INVALID_PARAM,
			"unsupported: this GPU does not encode H.264",
		),
		("caps", GENERIC, "NvEncGetEncodeCaps: Generic: the driver's reason"),
		(
			"preset",
			GENERIC,
			"NvEncGetEncodePresetConfigEx: Generic: the driver's reason",
		),
		(
			"initialize",
			GENERIC,
			"NvEncInitializeEncoder: Generic: the driver's reason",
		),
		(
			"create_output",
			GENERIC,
			"NvEncCreateBitstreamBuffer: Generic: the driver's reason",
		),
	] {
		driver(|driver| {
			*driver = Default::default();
			driver.partial_open = true;
		});
		fail(call, status);
		let error = Encoder::with_driver(&API, Mock::new().shared(), &config()).unwrap_err();
		assert_eq!(error.to_string(), expected);
		let mut calls = calls();
		// An initialized session is flushed first.
		calls.retain(|call| *call != "eos");
		assert_eq!(calls[calls.len() - 2..], [call, "destroy_encoder"]);
	}

	// Without a session there is nothing to destroy.
	driver(|driver| *driver = Default::default());
	fail("open", GENERIC);
	Encoder::with_driver(&API, Mock::new().shared(), &config()).unwrap_err();
	assert_eq!(calls(), ["open"]);
}

/// The outputs made before one the driver refuses are destroyed, and before their session.
#[test]
fn a_failed_output_destroys_the_others() {
	driver(|driver| {
		driver.reset();
		driver.fail_after = Some((2, "create_output", GENERIC));
	});
	let mut config = config();
	config.queue_depth = NonZeroUsize::new(3).unwrap();
	Encoder::with_driver(&API, Mock::new().shared(), &config).unwrap_err();
	let calls = calls();
	assert_eq!(
		calls[calls.len() - 7..],
		[
			"create_output",
			"create_output",
			"create_output",
			"eos",
			"destroy_output",
			"destroy_output",
			"destroy_encoder"
		]
	);
}

/// Failing to destroy a session that failed to open is reported beside the first failure.
#[test]
fn a_failed_cleanup_keeps_the_open_error() {
	driver(|driver| {
		*driver = Default::default();
		driver.partial_open = true;
	});
	fail("open", NVENCSTATUS::NV_ENC_ERR_NO_ENCODE_DEVICE);
	fail("destroy_encoder", NVENCSTATUS::NV_ENC_ERR_INVALID_PTR);
	match Encoder::with_driver(&API, Mock::new().shared(), &config()).unwrap_err() {
		Error::Call { error, .. } => {
			assert_eq!(error.kind(), ErrorKind::NoEncodeDevice);
			assert_eq!(error.cleanup().map(EncodeError::kind), Some(ErrorKind::InvalidPtr));
		}
		other => panic!("{other:?}"),
	}
}

#[test]
fn an_impossible_configuration_never_reaches_the_driver() {
	let device = Mock::new();
	driver(|driver| *driver = Default::default());
	let mut cfg = config();
	cfg.size.width = 5;
	let refused = Encoder::with_driver(&API, device.shared(), &cfg);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty());

	// Wrong-scale QP bounds are refused in both directions before any session or GPU resource opens.
	for (codec, qp) in [
		(Codec::Av1, Qp::new(Some(20), Some(40)).unwrap()),
		(Codec::Av1, Qp::new(Some(1), None).unwrap()),
		(Codec::H264(Profile::High), Qp::av1(Some(20), Some(40)).unwrap()),
		(Codec::H265, Qp::av1(Some(0), Some(255)).unwrap()),
		(Codec::H265, Qp::av1(None, Some(51)).unwrap()),
	] {
		let mut cfg = config();
		cfg.codec = codec;
		cfg.qp = qp;
		let refused = Encoder::with_driver(&API, device.shared(), &cfg);
		assert!(
			matches!(refused, Err(Error::Invalid(_))),
			"{codec:?} {qp:?}: {refused:?}"
		);
		assert!(calls().is_empty(), "{codec:?} {qp:?} reached the driver");
		driver(|driver| {
			assert!(driver.destroyed.is_empty());
			assert!(driver.is_idle());
		});
		assert_eq!(device.live(), 0);
	}
}

/// Held by a test on the real driver until its session is gone. Each unit test counts only its own, so
/// nothing would park one that the driver goes on to read.
static REAL_DRIVER: Mutex<()> = Mutex::new(());

/// An encoder that ended must still close its session: one left open at exit deadlocks the driver's
/// exit handler, so this process would never exit.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn an_ended_encoder_lets_the_process_exit() {
	let _turn = cuda::lock(&REAL_DRIVER);
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let mut config = config();
	config.size = Size::new(320, 240);
	config.queue_depth = NonZeroUsize::new(3).unwrap();
	let mut encoder = Encoder::open(&cuda, &config).unwrap();
	for _ in 0..3 {
		let mut input = cuda::Buffer::new(&cuda, config.size).unwrap();
		input.upload(&vec![128; 320 * 240 * 3 / 2]).unwrap();
		encoder.submit(Arc::new(input), Force::None).unwrap();
	}
	// SAFETY: the null output this asks the driver for is refused rather than waited on.
	let failure = unsafe { encoder.session.read(ptr::null_mut(), &mut None, None) }.unwrap_err();
	encoder.end(failure);
	assert!(matches!(encoder.receive(&mut Vec::new()), Err(Error::Ended { .. })));
}

/// A copy into an input that has not even started when it is submitted is still done before the driver
/// reads it, rather than what was there before.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC, NVDEC, and its driver"]
fn an_encode_waits_for_a_copy_that_has_not_started() {
	unsafe extern "C" fn hold(_: *mut c_void) {
		std::thread::sleep(std::time::Duration::from_millis(100));
	}
	const STALE: u8 = 60;
	const FRESH: u8 = 180;
	let _turn = cuda::lock(&REAL_DRIVER);
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let device: Arc<dyn Device> = cuda.clone();
	let mut config = config();
	config.size = Size::new(1280, 720);
	config.queue_depth = NonZeroUsize::new(3).unwrap();
	let filled = |luma| {
		let mut buffer = cuda::Buffer::new(&cuda, config.size).unwrap();
		buffer.upload(&vec![luma; 1280 * 720 * 3 / 2]).unwrap();
		buffer
	};
	let (source, stream) = (Arc::new(filled(FRESH)), cuda::Stream::new(&device).unwrap());
	let mut encoder = Encoder::open(&cuda, &config).unwrap();
	let mut decoder =
		crate::decode::Decoder::open(&cuda, &crate::decode::Config::new(crate::decode::Codec::H264)).unwrap();
	for round in 0..4 {
		let mut inputs = [(); 3].map(|()| filled(STALE));
		for input in &mut inputs {
			let event = cuda::Event::new(&device).unwrap();
			device.bind().unwrap();
			// SAFETY: the context is current and owns the stream, whose callback uses nothing. The guard
			// keeps both ends of the copy.
			unsafe {
				cudarc::driver::result::stream::launch_host_function(stream.raw(), hold, ptr::null_mut()).unwrap();
				input
					.enqueue(source.address_raw(), source.pitch(), stream.raw())
					.unwrap();
				let copy = input.guard(event, source.clone(), None);
				copy.record(stream.raw()).unwrap();
				input.set_pending(copy);
			}
		}
		for input in inputs {
			encoder.submit(Arc::new(input), Force::Idr).unwrap();
		}
		for _ in 0..3 {
			let mut data = Vec::new();
			encoder.receive(&mut data).unwrap().unwrap();
			decoder.decode(&data, 0).unwrap();
			let mut nv12 = Vec::new();
			decoder
				.receive()
				.expect("an IDR picture")
				.buffer
				.download(&mut nv12)
				.unwrap();
			let off = nv12.iter().map(|sample| sample.abs_diff(FRESH)).max().unwrap();
			assert!(off < 8, "round {round}: a sample is off by {off}");
		}
	}
}

/// Open a session on the current driver.
fn session(device: &Arc<Mock>) -> Session {
	let mut session = Session::open(&API, device.shared()).unwrap();
	initialize(&mut session).unwrap();
	session
}

fn initialize(session: &mut Session) -> Result<(), Failure> {
	let mut settings = NV_ENC_CONFIG::default();
	let mut params = initialize_params(&config(), &mut settings);
	// SAFETY: `params` points at `settings`.
	unsafe { session.initialize(&mut params) }
}

/// Take the sessions destroyed since the last time, in order.
fn destroyed() -> Vec<usize> {
	driver(|driver| mem::take(&mut driver.destroyed))
}

/// The driver crashes if the first session goes before the others, so it goes last, whichever were
/// opened or dropped in between.
#[test]
fn a_starter_dropped_first_is_destroyed_last() {
	let device = Mock::new();
	let (first, second) = (session(&device), session(&device));
	let [a, b] = [&first, &second].map(|session| session.raw().addr());
	drop(first);
	assert_eq!(destroyed(), []);

	let third = session(&device);
	let c = third.raw().addr();
	drop(second);
	assert_eq!(destroyed(), [b]);
	// The device outlives the parked session: held here, by `third`, and by it.
	assert_eq!(Arc::strong_count(&device), 3);

	drop(third);
	assert_eq!(destroyed(), [c, a]);
	assert_eq!(Arc::strong_count(&device), 1);
}

#[test]
fn a_starter_dropped_last_is_destroyed_at_once() {
	let device = Mock::new();
	let (first, second) = (session(&device), session(&device));
	let [a, b] = [&first, &second].map(|session| session.raw().addr());
	drop(second);
	assert_eq!(destroyed(), [b]);
	drop(first);
	assert_eq!(destroyed(), [a]);
}

/// The driver's worker reads the first session it initialized, not the first it opened. One it never
/// initialized, or refused to, holds nothing up.
#[test]
fn the_starter_is_the_first_initialized() {
	let device = Mock::new();
	let open = || Session::open(&API, device.shared()).unwrap();
	let (mut idle, mut refused, mut late) = (open(), open(), open());
	fail("initialize", GENERIC);
	initialize(&mut refused).unwrap_err();
	let first = session(&device);
	initialize(&mut late).unwrap();
	let [i, r, l, f] = [&idle, &refused, &late, &first].map(|session| session.raw().addr());

	drop(refused);
	assert_eq!(destroyed(), [r]);
	drop(first);
	assert_eq!(destroyed(), [], "destroyed the session the driver goes on to read");
	drop(late);
	assert_eq!(destroyed(), [l, f]);

	// The next generation's, though it is the oldest open.
	initialize(&mut idle).unwrap();
	drop((idle, session(&device)));
	assert_eq!(destroyed().last(), Some(&i));
}

/// Once every session is gone, the next one opened is a starter again.
#[test]
fn each_generation_has_its_own_starter() {
	let device = Mock::new();
	for _ in 0..2 {
		let (first, second) = (session(&device), session(&device));
		let [a, b] = [&first, &second].map(|session| session.raw().addr());
		drop(first);
		assert_eq!(destroyed(), []);
		drop(second);
		assert_eq!(destroyed(), [b, a]);
	}
}

/// What a failed open leaves behind is destroyed at once, and is neither a starter nor live.
#[test]
fn a_failed_open_is_not_a_session() {
	let device = Mock::new();
	let fail_open = || {
		driver(|driver| driver.partial_open = true);
		fail("open", GENERIC);
		assert!(Session::open(&API, device.shared()).is_err());
		assert_eq!(destroyed().len(), 1);
	};
	fail_open();
	let (first, second) = (session(&device), session(&device));
	let [a, b] = [&first, &second].map(|session| session.raw().addr());
	drop(first);
	fail_open();
	assert_eq!(destroyed(), []);
	drop(second);
	assert_eq!(destroyed(), [b, a]);
}

/// A parked encoder is still flushed and its resources released when it drops.
#[test]
fn a_parked_encoder_releases_its_resources() {
	let device = Mock::new();
	let mut encoder = open(&device);
	let other = session(&device);
	encode(&mut encoder, &buffer(&device), Force::None).unwrap();
	calls();
	drop(encoder);
	assert_eq!(calls(), ["eos", "unregister", "destroy_output"]);
	assert_eq!(device.live(), 0);
	drop(other);
	assert_eq!(calls(), ["destroy_encoder", "destroy_encoder"]);
}

/// Run the same script on the original Rust FIFO and the proven ring. The
/// driver echoes the submission number written into the selected output.
#[test]
fn oracle_ring() {
	let device = Mock::new();
	let mut seed = 0xc001cafeu32;
	for depth in 1..=MAX_QUEUE_DEPTH {
		driver(|d| *d = Default::default());
		let mut encoder = open_ring(&device, depth);
		driver(|d| d.echo = true);
		let inputs: Vec<_> = (0..=depth).map(|_| buffer(&device)).collect();
		let mut fifo = std::collections::VecDeque::new();
		let mut place = 0u8;
		for _ in 0..if cfg!(miri) { 8 } else { 1024 } {
			seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
			match seed >> 29 {
				0..=3 => {
					let index = seed as usize % inputs.len();
					let result = encoder.submit(inputs[index].clone(), Force::None);
					if fifo.len() == depth {
						assert!(matches!(result, Err(Error::QueueFull)));
					} else if fifo.iter().any(|&(i, _)| i == index) {
						assert!(matches!(result, Err(Error::Invalid(_))));
					} else {
						result.unwrap();
						fifo.push_back((index, place));
						place = place.wrapping_add(1);
					}
				}
				4 => encoder.flush().unwrap(),
				5 => {
					let value = NonZeroU32::new(seed).unwrap();
					let refuse = seed & 1 == 0;
					if refuse {
						fail("reconfigure", GENERIC);
					}
					let result = encoder.set_bitrate(value);
					assert_eq!(result.is_ok(), !refuse);
					driver(|d| {
						let rc = d.settings.last().unwrap().1.rcParams;
						assert_eq!((rc.averageBitRate, rc.vbvBufferSize), (seed, seed / 10));
					});
				}
				_ => {
					let mut data = Vec::new();
					let result = encoder.receive(&mut data).unwrap();
					if let Some((i, expected)) = fifo.pop_front() {
						assert_eq!(data, [expected]);
						assert!(Arc::ptr_eq(&result.unwrap().input, &inputs[i]));
					} else {
						assert!(result.is_none());
					}
				}
			}
			assert_eq!(encoder.is_full(), fifo.len() == depth);
		}
		drop(encoder);
		driver(|d| assert!(d.is_idle()));
	}
}

#[test]
fn inconsistent_or_malformed_limits_refuse_the_session() {
	for caps in [[i32::MIN, 0, 0, 0], [201, 49, 200, 4096], [0, 0, -2, i32::MAX]] {
		assert!(matches!(open_within(Codec::H265, caps), Err(Error::Unsupported(_))));
		assert_eq!(calls().last(), Some(&"destroy_encoder"));
	}
}

#[test]
fn leaks_when_the_driver_loses_an_input_handle() {
	for operation in ["register", "map"] {
		let device = Mock::new();
		driver(|d| *d = Default::default());
		let mut encoder = open(&device);
		let input = buffer(&device);
		driver(|d| d.null_handle = Some(operation));
		assert!(matches!(encoder.submit(input.clone(),Force::None),
			Err(Error::Ended { error, .. }) if error.kind() == ErrorKind::InvalidPtr
				&& error.to_string().contains("null handle")));
		assert!(input.address().is_err());
		drop((encoder, input));
		let calls = calls();
		assert!(!calls.contains(&"encode") && !calls.contains(&"unregister"));
		assert_eq!(device.live(), 1);
	}
}

#[test]
fn output_allocation_failure_keeps_the_reference_for_retry_or_drop() {
	for flush in [false, true] {
		for retry in [false, true] {
			let device = Mock::new();
			let mut encoder = open_ring(&device, 2);
			driver(|d| d.echo = true);
			encoder.submit(buffer(&device), Force::Idr).unwrap();
			encoder.submit(buffer(&device), Force::None).unwrap();
			let mut out = vec![42];
			session::FAIL_RESERVE.set(true);
			let result = if flush {
				encoder.flush()
			} else {
				encoder.receive(&mut out).map(drop)
			};
			assert!(matches!(result,Err(Error::Call {error,..}) if error.kind() == ErrorKind::OutOfMemory));
			assert!(encoder.is_full());
			assert_eq!(out, [42]);
			if retry {
				if flush {
					encoder.flush().unwrap();
				}
				assert!(encoder.receive(&mut out).unwrap().unwrap().keyframe);
				assert!(!encoder.receive(&mut out).unwrap().unwrap().keyframe);
				assert_eq!(out, [42, 0, 1]);
			}
			drop(encoder);
			assert_eq!(calls().iter().filter(|&&c| c == "lock").count(), 2);
			driver(|d| assert!(d.is_idle()));
			assert_eq!(device.live(), 0);
		}
	}
}

#[test]
fn oracle_status() {
	let encoder = open(&Mock::new());
	assert!(encoder.session.check("status", NVENCSTATUS(0)).is_ok());
	for raw in (1..=27).chain([u32::MAX]) {
		let failure = encoder.session.check("status", NVENCSTATUS(raw)).unwrap_err();
		let error = failure.error;
		if raw > 26 {
			assert_eq!(error.kind(), ErrorKind::Generic);
			assert_eq!(error.string(), Some(format!("unknown NVENC status {raw}").as_str()));
		} else {
			assert_eq!(error.kind() as u32, raw);
			assert_eq!(error.string().is_some(), !matches!(raw, 10 | 13 | 17 | 18));
		}
	}
}

/// AV1 sessions configure zero-delay 8-bit 4:2:0 OBU encoding with repeated sequence headers,
/// force keyframes with `NV_ENC_PIC_FLAG_FORCEIDR`, and preserve AV1 settings across `set_bitrate`.
#[test]
fn av1_session_encodes_forces_idr_and_reconfigures() {
	let device = Mock::new();
	driver(|driver| *driver = Default::default());
	let mut cfg = config();
	cfg.codec = Codec::Av1;
	cfg.gop = NonZeroU32::new(60);
	cfg.qp = Qp::av1(Some(32), Some(200)).unwrap();
	cfg.color = Color::BT709;
	let mut encoder = Encoder::with_driver(&API, device.shared(), &cfg).unwrap();
	assert_eq!(
		calls(),
		[
			"open",
			"guid_count",
			"guids",
			"profile_count",
			"profiles",
			"caps",
			"caps",
			"caps",
			"caps",
			"preset",
			"initialize",
			"create_output"
		]
	);

	let check_av1_settings = |(params, settings): &(NV_ENC_INITIALIZE_PARAMS, NV_ENC_CONFIG), bitrate: u32| {
		assert_eq!(params.encodeGUID, NV_ENC_CODEC_AV1_GUID);
		assert_eq!((params.darWidth, params.darHeight), (4, 2));
		assert_eq!(settings.profileGUID, NV_ENC_AV1_PROFILE_MAIN_GUID);
		assert_eq!(settings.gopLength, 60);
		assert_eq!(settings.frameIntervalP, 1);
		assert_eq!(settings.rcParams.enableLookahead(), 0);
		assert_eq!(settings.rcParams.averageBitRate, bitrate);
		assert_eq!(settings.rcParams.enableMinQP(), 1);
		assert_eq!(settings.rcParams.enableMaxQP(), 1);
		assert_eq!(settings.rcParams.minQP.qpIntra, 32);
		assert_eq!(settings.rcParams.maxQP.qpIntra, 200);
		// SAFETY: AV1 sessions populate `av1Config`.
		let av1 = unsafe { settings.encodeCodecConfig.av1Config };
		assert_eq!(
			av1.level,
			crate::sys::nvEncodeAPI::NV_ENC_LEVEL::NV_ENC_LEVEL_AV1_AUTOSELECT.0
		);
		assert_eq!(av1.tier, crate::sys::nvEncodeAPI::NV_ENC_LEVEL::NV_ENC_TIER_AV1_0.0);
		assert_eq!(av1.outputAnnexBFormat(), 0);
		assert_eq!(av1.disableSeqHdr(), 0);
		assert_eq!(av1.repeatSeqHdr(), 1);
		assert_eq!(av1.enableIntraRefresh(), 0);
		assert_eq!(av1.chromaFormatIDC(), 1);
		assert_eq!(av1.inputPixelBitDepthMinus8(), 0);
		assert_eq!(av1.pixelBitDepthMinus8(), 0);
		assert_eq!(av1.idrPeriod, 60);
		assert_eq!(av1.colorPrimaries.0, 1);
		assert_eq!(av1.transferCharacteristics.0, 1);
		assert_eq!(av1.matrixCoefficients.0, 1);
		assert_eq!(av1.colorRange, 0);
	};
	driver(|driver| check_av1_settings(&driver.settings[0], 1_000_000));

	let input = buffer(&device);
	assert_eq!(
		encode(&mut encoder, &input, Force::None).unwrap(),
		(vec![1, 2, 3], false)
	);
	driver(|driver| driver.picture = (Some(vec![9, 8]), NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR));
	assert_eq!(encode(&mut encoder, &input, Force::Idr).unwrap(), (vec![9, 8], true));
	assert_eq!(
		driver(|driver| driver.flags.clone()),
		[0, NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0]
	);

	encoder.set_bitrate(NonZeroU32::new(500_000).unwrap()).unwrap();
	driver(|driver| {
		assert_eq!(driver.settings.len(), 2);
		check_av1_settings(&driver.settings[1], 500_000);
		assert_eq!(driver.settings[1].1.rcParams.vbvBufferSize, 50_000);
	});

	drop((encoder, input));
	assert_eq!(
		calls().last_chunk::<4>(),
		Some(&["eos", "unregister", "destroy_output", "destroy_encoder"])
	);
	assert_eq!(device.live(), 0);
}

/// Pre-Ada GPUs (missing `NV_ENC_CODEC_AV1_GUID` or `NV_ENC_AV1_PROFILE_MAIN_GUID`) fail at open
/// with `Error::Unsupported`, leaking no session, slot, or surface, and malformed GUID counts fail
/// without out-of-bounds reads.
#[test]
fn av1_is_refused_on_pre_ada_without_leaks() {
	let device = Mock::new();
	let mut av1_cfg = config();
	av1_cfg.codec = Codec::Av1;

	// Pre-Ada GPU: H.264 and H.265 only.
	driver(|driver| {
		*driver = Default::default();
		driver.encode_guids = vec![NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID];
	});
	let error = Encoder::with_driver(&API, device.shared(), &av1_cfg).unwrap_err();
	assert!(
		matches!(&error, Error::Unsupported(reason) if reason.contains("AV1")),
		"{error:?}"
	);
	assert_eq!(calls(), ["open", "guid_count", "guids", "destroy_encoder"]);
	driver(|driver| {
		assert_eq!(driver.destroyed.len(), 1);
		assert!(driver.is_idle());
	});

	// Empty codec GUID list: refuses without calling `NvEncGetEncodeGUIDs`.
	driver(|driver| {
		*driver = Default::default();
		driver.encode_guids.clear();
	});
	let error = Encoder::with_driver(&API, device.shared(), &av1_cfg).unwrap_err();
	assert!(matches!(&error, Error::Unsupported(reason) if reason.contains("AV1")));
	assert_eq!(calls(), ["open", "guid_count", "destroy_encoder"]);

	// AV1 codec listed, but Main profile absent.
	driver(|driver| {
		*driver = Default::default();
		driver
			.profile_guids
			.iter_mut()
			.find(|(guid, _)| *guid == NV_ENC_CODEC_AV1_GUID)
			.unwrap()
			.1
			.clear();
	});
	let error = Encoder::with_driver(&API, device.shared(), &av1_cfg).unwrap_err();
	assert!(
		matches!(&error, Error::Unsupported(reason) if reason.contains("AV1") && reason.contains("profile")),
		"{error:?}"
	);
	assert_eq!(
		calls(),
		["open", "guid_count", "guids", "profile_count", "destroy_encoder"]
	);

	// AV1 codec listed, profile list populated without `NV_ENC_AV1_PROFILE_MAIN_GUID`.
	driver(|driver| {
		*driver = Default::default();
		driver
			.profile_guids
			.iter_mut()
			.find(|(guid, _)| *guid == NV_ENC_CODEC_AV1_GUID)
			.unwrap()
			.1 = vec![NV_ENC_CODEC_H264_GUID];
	});
	let error = Encoder::with_driver(&API, device.shared(), &av1_cfg).unwrap_err();
	assert!(
		matches!(&error, Error::Unsupported(reason) if reason.contains("AV1") && reason.contains("profile")),
		"{error:?}"
	);
	assert_eq!(
		calls(),
		[
			"open",
			"guid_count",
			"guids",
			"profile_count",
			"profiles",
			"destroy_encoder"
		]
	);

	// Driver reports more GUIDs than allocated: fail cleanly without slicing past the buffer.
	for bad in ["guids", "profiles"] {
		driver(|driver| {
			*driver = Default::default();
			driver.bad_guid_count = Some(bad);
		});
		let error = Encoder::with_driver(&API, device.shared(), &av1_cfg).unwrap_err();
		assert!(
			matches!(&error, Error::Call { error, .. } if error.kind() == ErrorKind::InvalidPtr),
			"{bad}: {error:?}"
		);
		assert_eq!(calls().last(), Some(&"destroy_encoder"));
	}

	// Opening H.264 right after pre-Ada AV1 refusals works cleanly with zero leaked state.
	driver(|driver| {
		*driver = Default::default();
		driver.encode_guids = vec![NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID];
	});
	let mut h264 = Encoder::with_driver(&API, device.shared(), &config()).unwrap();
	let input = buffer(&device);
	encode(&mut h264, &input, Force::None).unwrap();
	drop((h264, input));
	driver(|driver| assert!(driver.is_idle()));
	assert_eq!(device.live(), 0);
}

/// An AV1 error mid-queue retires unfinished inputs, keeps already-flushed output, and closes cleanly.
#[test]
fn leaks_av1_lost_picture_and_retires_its_input() {
	let device = Mock::new();
	driver(|driver| driver.reset());
	let mut cfg = config();
	cfg.codec = Codec::Av1;
	cfg.queue_depth = NonZeroUsize::new(2).unwrap();
	let mut encoder = Encoder::with_driver(&API, device.shared(), &cfg).unwrap();
	let inputs = [buffer(&device), buffer(&device)];
	encoder.submit(inputs[0].clone(), Force::Idr).unwrap();
	encoder.submit(inputs[1].clone(), Force::None).unwrap();
	calls();

	driver(|driver| driver.fail_after = Some((1, "lock", GENERIC)));
	assert!(matches!(encoder.flush(), Err(Error::Ended { .. })));

	let mut out = Vec::new();
	let first = encoder.receive(&mut out).unwrap().unwrap();
	assert!(Arc::ptr_eq(&first.input, &inputs[0]));
	assert!(matches!(encoder.receive(&mut out), Err(Error::Ended { .. })));
	assert!(inputs[0].address().is_ok());
	assert!(inputs[1].address().is_err());

	drop((encoder, first, inputs));
	assert_eq!(calls().last(), Some(&"destroy_encoder"));
	assert_eq!(device.live(), 1, "only the lost picture's retired input remains");
}
