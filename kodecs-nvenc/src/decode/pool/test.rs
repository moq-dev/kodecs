use super::{
	super::{
		Decoder,
		mock::{API, Event, Format, decode, driver, reset},
	},
	*,
};
use crate::cuda::mock::Mock;

fn pool(max_idle: usize, width: u32, height: u32) -> Pool {
	Pool::new(NonZeroUsize::new(max_idle).unwrap(), Size::new(width, height))
}

fn config(pool: &Pool, codec: Codec) -> Config {
	Config {
		pool: Some(pool.clone()),
		..Config::new(codec)
	}
}

/// Decode one picture of `format` from open to close.
fn stream(device: &Arc<Mock>, config: &Config, format: Format) {
	let mut decoder = Decoder::with_driver(&API, device.shared(), config).unwrap();
	let packet = vec![Event::Sequence(format), decode(0, 1), Event::Display(0)];
	driver(|driver| driver.packets.push_back(packet));
	decoder.decode(&[1], 0).unwrap();
	assert!(decoder.receive().is_some());
}

fn created() -> usize {
	driver(|driver| driver.created.len())
}

#[test]
fn a_prewarmed_decoder_serves_one_stream_after_another() {
	let device = reset();
	let pool = pool(1, 128, 64);
	let config = config(&pool, Codec::H264);
	assert!(pool.prewarm_with(&API, &device.shared(), &config).unwrap());
	assert!(
		!pool.prewarm_with(&API, &device.shared(), &config).unwrap(),
		"the pool is full"
	);
	for (width, height) in [(64, 32), (128, 64), (48, 16)] {
		stream(&device, &config, Format::new(width, height));
		assert_eq!(pool.idle(), 1);
	}
	assert_eq!(created(), 1);
	driver(|driver| {
		let info = &driver.created[0];
		assert_eq!(
			(
				info.ulMaxWidth,
				info.ulMaxHeight,
				info.ulNumDecodeSurfaces,
				info.ulNumOutputSurfaces
			),
			(128, 64, 20, 3)
		);
		assert_eq!(driver.surfaces, 20);
	});
	drop((pool, config));
	driver(|driver| assert!(driver.is_empty()));
}

/// Streams the pool has no room for decode without it, and leave it alone.
#[test]
fn streams_that_do_not_fit_get_their_own() {
	let device = reset();
	let small = pool(2, 128, 64);
	let many_surfaces = Format {
		surfaces: 21,
		..Format::new(64, 32)
	};
	for format in [Format::new(256, 64), Format::new(64, 128), many_surfaces] {
		stream(&device, &config(&small, Codec::H264), format);
	}
	let av1 = Format {
		max: Some(Size::new(64, 32)),
		..Format::new(64, 32)
	};
	stream(&device, &config(&small, Codec::Av1), av1);
	assert!(
		!small
			.prewarm_with(&API, &device.shared(), &config(&small, Codec::Av1))
			.unwrap()
	);
	assert_eq!(small.idle(), 0);

	// A pool of pictures the GPU cannot decode says so, and costs the streams it can nothing.
	let huge = pool(1, 8192, 8192);
	let config = config(&huge, Codec::H264);
	assert!(matches!(
		huge.prewarm_with(&API, &device.shared(), &config),
		Err(Error::Unsupported(_))
	));
	stream(&device, &config, Format::new(64, 32));
	assert_eq!(huge.idle(), 0);
}

/// A decoder keeps its codec, deinterlacing, and context, so only a stream with the same takes it.
#[test]
fn an_idle_decoder_serves_only_its_kind() {
	let device = reset();
	let pool = pool(4, 128, 64);
	let progressive = Format::new(64, 32);
	let interlaced = Format {
		progressive: false,
		..progressive
	};
	let h264 = config(&pool, Codec::H264);
	stream(&device, &h264, progressive);
	stream(&device, &h264, interlaced);
	stream(&device, &config(&pool, Codec::H265), progressive);
	let other = Mock::other();
	driver(|driver| driver.device = Some(other.clone()));
	stream(&other, &h264, progressive);
	driver(|driver| driver.device = Some(device.clone()));
	assert_eq!((created(), pool.idle()), (4, 4));
	for format in [progressive, interlaced] {
		stream(&device, &h264, format);
	}
	assert_eq!((created(), pool.idle()), (4, 4));
}

/// Switching from interlaced to progressive releases the active decoder, evicting the other
/// GPU's oldest idle decoder just before reconfiguring ours.
#[test]
fn pool_eviction_preserves_the_stream_context() {
	let device = reset();
	let pool = pool(2, 128, 64);
	let config = config(&pool, Codec::H264);
	assert!(pool.prewarm_with(&API, &Mock::other().shared(), &config).unwrap());
	assert!(pool.prewarm_with(&API, &device.shared(), &config).unwrap());
	let progressive = Format::new(64, 32);
	let interlaced = Format {
		progressive: false,
		..progressive
	};
	let mut decoder = Decoder::with_driver(&API, device.shared(), &config).unwrap();
	driver(|driver| {
		driver.packets.push_back(vec![
			Event::Sequence(interlaced),
			Event::Sequence(progressive),
			decode(0, 1),
		]);
	});
	decoder.decode(&[1], 0).unwrap();
	assert!(device.is_current());
	driver(|driver| {
		assert_eq!(driver.created.len(), 3);
		assert_eq!(driver.reconfigured.len(), 1);
		assert!(driver.calls.contains(&"destroy"));
	});
	drop((decoder, pool, config));
	driver(|driver| assert!(driver.is_empty()));
}

/// Decoders of every queue depth are kept, each with that many output surfaces and one more, and only
/// for streams of the same depth.
#[test]
fn a_pooled_decoder_serves_its_own_queue_depth() {
	let device = reset();
	let pool = pool(2, 128, 64);
	let configs = [1, 3].map(|depth| Config {
		queue_depth: NonZeroUsize::new(depth).unwrap(),
		..config(&pool, Codec::H264)
	});
	assert!(pool.prewarm_with(&API, &device.shared(), &configs[1]).unwrap());
	for config in [&configs[0], &configs[1], &configs[1], &configs[0]] {
		stream(&device, config, Format::new(64, 32));
	}
	assert_eq!((created(), pool.idle()), (2, 2));
	let surfaces = driver(|driver| [0, 1].map(|index| driver.created[index].ulNumOutputSurfaces));
	assert_eq!(surfaces, [4, 2]);

	let config = Config {
		queue_depth: NonZeroUsize::new(9).unwrap(),
		..configs[0].clone()
	};
	let refused = pool.prewarm_with(&API, &device.shared(), &config);
	assert!(matches!(refused, Err(Error::Cuda(_))), "{refused:?}");
}

/// A decoder that failed is destroyed, and so is an idle one that will not reconfigure, which costs
/// the stream only a new one.
#[test]
fn a_failed_decoder_never_comes_back() {
	let device = reset();
	let pool = pool(1, 128, 64);
	let config = config(&pool, Codec::H264);
	stream(&device, &config, Format::new(64, 32));
	driver(|driver| driver.fail.push("reconfigure"));
	stream(&device, &config, Format::new(64, 32));
	assert_eq!((created(), pool.idle()), (2, 1));

	let mut decoder = Decoder::with_driver(&API, device.shared(), &config).unwrap();
	driver(|driver| {
		driver.fail.push("decode");
		driver
			.packets
			.push_back(vec![Event::Sequence(Format::new(64, 32)), decode(0, 1)]);
	});
	decoder.decode(&[1], 0).unwrap_err();
	drop(decoder);
	assert_eq!(pool.idle(), 0);
	driver(|driver| assert!(driver.is_empty()));
}

/// The decoder idle longest makes room, and a prewarm under way counts as one.
#[test]
fn slots_stay_within_their_maximum() {
	let mut slots = Slots::new();
	assert!(slots.reserve(2) && slots.reserve(2) && !slots.reserve(2));
	slots.opening = 0;
	assert_eq!(
		[slots.give(1, 2), slots.give(2, 2), slots.give(3, 2)],
		[None, None, Some(1)]
	);
	assert!(!slots.reserve(2));
	assert_eq!((slots.take(|n| *n == 3), slots.take(|n| *n == 3)), (Some(3), None));
	assert!(slots.reserve(2));
}
