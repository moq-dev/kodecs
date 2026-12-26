use super::{
	mock::{calls, driver, API},
	*,
};
use crate::{
	cuda::{mock::Mock, Buffers},
	sys::nvEncodeAPI::{NVENCSTATUS, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID},
};
use std::num::NonZeroUsize;

const SIZE: Size = Size::new(4, 2);

fn config() -> Config {
	let rate = Rate::Constant {
		bitrate: 1_000_000,
		buffer: 100_000,
	};
	Config::new(
		Codec::H264(Profile::High),
		SIZE,
		Framerate::new(30, 1),
		rate,
		Color::BT601,
	)
}

/// Open an encoder on a new driver, forgetting the calls that took.
fn open(device: &Arc<Mock>) -> Encoder {
	driver(|driver| *driver = Default::default());
	let encoder = Encoder::with_driver(&API, device.shared(), &config()).unwrap();
	calls();
	encoder
}

fn buffer(device: &Arc<Mock>) -> cuda::Buffer {
	device.wrap(SIZE, 4, vec![0; 12])
}

fn fail(call: &'static str, status: NVENCSTATUS) {
	driver(|driver| driver.fail.push((call, status)));
}

const GENERIC: NVENCSTATUS = NVENCSTATUS::NV_ENC_ERR_GENERIC;

/// One call submits a picture, waits for it, and frees its input, and dropping the encoder flushes,
/// releases, and destroys, in that order.
#[test]
fn encode_returns_the_picture_it_was_given() {
	let device = Mock::new();
	driver(|driver| *driver = Default::default());
	let mut encoder = Encoder::with_driver(&API, device.shared(), &config()).unwrap();
	assert_eq!(
		calls(),
		[
			"open",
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
		assert_eq!((params.frameRateNum, params.frameRateDen), (30, 1));
		assert_eq!(params.enablePTD, 1);
	});

	let input = buffer(&device);
	let encoded = encoder.encode(&input, Force::None).unwrap();
	assert_eq!(
		(encoded.data.as_slice(), encoded.keyframe),
		([1, 2, 3].as_slice(), false)
	);
	assert_eq!(calls(), ["register", "map", "encode", "lock", "unlock", "unmap"]);

	driver(|driver| driver.picture = (Some(vec![4]), NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR));
	let encoded = encoder.encode(&input, Force::Idr).unwrap();
	assert_eq!((encoded.data.as_slice(), encoded.keyframe), ([4].as_slice(), true));
	assert_eq!(calls(), ["map", "encode", "lock", "unlock", "unmap"]);
	assert_eq!(
		driver(|driver| driver.flags.clone()),
		[0, NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0]
	);

	drop((encoder, input));
	assert_eq!(calls(), ["eos", "unregister", "destroy_output", "destroy_encoder"]);
	assert_eq!(device.live(), 0);
}

/// Submitted pictures retain their shared input until FIFO receive, and the
/// caller's output vector is reused by the ring API.
#[test]
fn submit_and_receive_recycles_shared_input() {
	let device = Mock::new();
	let mut config = config();
	config.queue_depth = NonZeroUsize::new(2).unwrap();
	let mut encoder = Encoder::with_driver(&API, device.shared(), &config).unwrap();
	let first = Arc::new(buffer(&device));
	let second = Arc::new(buffer(&device));
	assert_eq!(calls().iter().filter(|call| **call == "create_output").count(), 2);
	encoder.submit(first.clone(), Force::None).unwrap();
	encoder.submit(second.clone(), Force::Idr).unwrap();
	let mut out = Vec::with_capacity(16);
	let (encoded, returned) = encoder.receive(&mut out).unwrap();
	assert!(!encoded.keyframe);
	assert_eq!(&out, &[1, 2, 3]);
	assert!(Arc::ptr_eq(&returned, &first));
	let (encoded, returned) = encoder.receive(&mut out).unwrap();
	assert!(
		!encoded.keyframe,
		"the scripted driver reports P pictures for both slots"
	);
	assert!(Arc::ptr_eq(&returned, &second));
	assert_eq!(&out, &[1, 2, 3]);
	drop((encoder, first, second));
}

/// An empty output may come at a null address, and a picture type newer than the headers is no
/// keyframe.
#[test]
fn unusual_pictures_come_back() {
	let device = Mock::new();
	let mut encoder = open(&device);
	driver(|driver| driver.picture = (Some(Vec::new()), NV_ENC_PIC_TYPE(0x7fff_0000)));
	let encoded = encoder.encode(&buffer(&device), Force::None).unwrap();
	assert_eq!((encoded.data.len(), encoded.keyframe), (0, false));
}

/// The driver is told the encoder's width of the whole buffer, whose rows locate its chroma.
#[test]
fn a_larger_buffer_registers_its_own_rows() {
	let device = Mock::new();
	let mut encoder = open(&device);
	let input = device.wrap(Size::new(6, 4), 8, vec![0; 8 * 6]);
	encoder.encode(&input, Force::None).unwrap();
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
		encoder.encode(&pool.alloc().unwrap(), Force::None).unwrap();
	}
	assert_eq!(calls().iter().filter(|call| **call == "register").count(), 1);

	drop(pool);
	assert_eq!(device.live(), 1, "freed memory that is still registered");
	let wrapped = buffer(&device);
	encoder.encode(&wrapped, Force::None).unwrap();
	assert_eq!(calls()[..2], ["unregister", "register"]);
	assert_eq!(device.live(), 1, "only the wrapped buffer");

	// Memory of the same address and shape is still other memory.
	drop(wrapped);
	encoder.encode(&buffer(&device), Force::None).unwrap();
	assert_eq!(calls()[..2], ["unregister", "register"]);
}

/// Encoders that share an input, such as a ladder of bitrates, don't keep it alive for each other.
#[test]
fn encoders_release_a_shared_input() {
	let device = Mock::new();
	let mut encoders = [open(&device), open(&device)];
	let (shared, next) = (buffer(&device), buffer(&device));
	for encoder in &mut encoders {
		encoder.encode(&shared, Force::None).unwrap();
	}
	drop(shared);
	for encoder in &mut encoders {
		assert_eq!(device.live(), 2);
		encoder.encode(&next, Force::None).unwrap();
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
		match encoder.encode(&input, Force::None) {
			Err(Error::Call { call, .. }) => assert_eq!(call, reason),
			other => panic!("{other:?}"),
		}
		encoder.encode(&input, Force::None).unwrap();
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
		encoder.encode(&other, Force::None).unwrap();
		calls();
		match call {
			"null" => driver(|driver| driver.picture.0 = None),
			_ => fail(call, status),
		}
		let ended = encoder.encode(&input, Force::None).unwrap_err();
		assert!(matches!(ended, Error::Ended { .. }), "{call}: {ended:?}");
		assert_eq!(calls().contains(&"unlock"), matches!(call, "unlock" | "unmap" | "null"));

		for later in [
			encoder.encode(&other, Force::None).map(drop),
			encoder.set_bitrate(500_000),
		] {
			assert_eq!(later.unwrap_err().to_string(), ended.to_string());
		}
		assert!(calls().is_empty(), "{call}: used an ended session");

		drop(encoder);
		assert_eq!(calls(), ["destroy_encoder"], "{call}");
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
	let (mut other, mut input) = (pool.alloc().unwrap(), pool.alloc().unwrap());
	let (kept, lost) = (other.address().unwrap(), input.address().unwrap());
	let (mut encoder, mut next) = (open(&device), open(&device));
	encoder.encode(&other, Force::None).unwrap();
	fail("lock", GENERIC);
	assert!(matches!(encoder.encode(&input, Force::None), Err(Error::Ended { .. })));

	for refused in [
		input.upload(&[0; 12]),
		input.copy_from(&other),
		other.copy_from(&input),
		{
			let mut out = Vec::new();
			input.download(&mut out).map(|_| ())
		},
	] {
		assert!(matches!(refused, Err(cuda::Error::Invalid(_))), "{refused:?}");
	}
	calls();
	let refused = next.encode(&input, Force::None);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty(), "gave the driver a retired input");

	// The encoder's other inputs are as usable as ever.
	other.upload(&[0; 12]).unwrap();
	next.encode(&other, Force::None).unwrap();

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
	encoder.encode(&buffer(&device), Force::None).unwrap();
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
		match encoder.encode(&input, Force::None) {
			Err(Error::Invalid(message)) => assert!(message.contains(reason), "{message}"),
			other => panic!("{other:?}"),
		}
	}
	let mut tall = config();
	tall.size = Size::new(4, 4);
	let mut encoder = Encoder::with_driver(&API, device.shared(), &tall).unwrap();
	calls();
	let refused = encoder.encode(&buffer(&device), Force::None);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty());
}

/// Each change scales from the opening rate, so a round trip lands back on it exactly.
#[test]
fn set_bitrate_does_not_drift() {
	let mut encoder = open(&Mock::new());
	for bitrate in [333_333, 1_000_000, 333_333, 1_000_000] {
		encoder.set_bitrate(bitrate).unwrap();
	}
	assert!(matches!(encoder.set_bitrate(0), Err(Error::Invalid(_))));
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
	let error = encoder.set_bitrate(500_000).unwrap_err();
	assert_eq!(
		error.to_string(),
		"NvEncReconfigureEncoder: UnsupportedParam: the driver's reason"
	);
	encoder.set_bitrate(500_000).unwrap();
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
		let calls = calls();
		assert_eq!(calls[calls.len() - 2..], [call, "destroy_encoder"]);
	}

	// Without a session there is nothing to destroy.
	driver(|driver| *driver = Default::default());
	fail("open", GENERIC);
	Encoder::with_driver(&API, Mock::new().shared(), &config()).unwrap_err();
	assert_eq!(calls(), ["open"]);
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
	driver(|driver| *driver = Default::default());
	let mut config = config();
	config.size.width = 5;
	let refused = Encoder::with_driver(&API, Mock::new().shared(), &config);
	assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
	assert!(calls().is_empty());
}

/// An encoder that ended must still close its session: one left open at exit deadlocks the driver's
/// exit handler, so this process would never exit.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn an_ended_encoder_lets_the_process_exit() {
	let cuda = cuda::open(0).expect("an NVIDIA GPU");
	let mut config = config();
	config.size = Size::new(320, 240);
	let mut encoder = Encoder::open(&cuda, &config).unwrap();
	let mut input = cuda::Buffer::new(&cuda, config.size).unwrap();
	input.upload(&vec![128; 320 * 240 * 3 / 2]).unwrap();
	encoder.encode(&input, Force::None).unwrap();
	// SAFETY: the null output this asks the driver for is refused rather than waited on.
	let mut out = Vec::new();
	let failure = unsafe { encoder.session.read(ptr::null_mut(), &mut out) }.unwrap_err();
	encoder.end(failure, &input);
	assert!(matches!(encoder.encode(&input, Force::None), Err(Error::Ended { .. })));
}

/// Open a session on the current driver.
fn session(device: &Arc<Mock>) -> Session {
	Session::open(&API, device.shared()).unwrap()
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
	encoder.encode(&buffer(&device), Force::None).unwrap();
	calls();
	drop(encoder);
	assert_eq!(calls(), ["eos", "unregister", "destroy_output"]);
	assert_eq!(device.live(), 0);
	drop(other);
	assert_eq!(calls(), ["destroy_encoder", "destroy_encoder"]);
}
