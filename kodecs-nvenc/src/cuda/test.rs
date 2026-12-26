use super::*;
use mock::Mock;

fn download(buffer: &Buffer) -> Result<Vec<u8>, Error> {
	let mut out = Vec::new();
	buffer.download(&mut out)?;
	Ok(out)
}

/// A picture whose every sample differs from its neighbors', at `pitch` with junk between rows.
fn picture(size: Size, pitch: u32, seed: u8) -> (Vec<u8>, Vec<u8>) {
	let (width, pitch) = (size.width as usize, pitch as usize);
	let packed: Vec<u8> = (0..width * size.rows())
		.map(|i| (i as u8).wrapping_mul(7) ^ seed)
		.collect();
	let mut padded = vec![0xBB; pitch * size.rows()];
	for (row, samples) in packed.chunks(width).enumerate() {
		padded[row * pitch..][..width].copy_from_slice(samples);
	}
	(packed, padded)
}

fn allocate(device: &Arc<Mock>, size: Size) -> Buffer {
	Buffers::new(&device.shared(), size, 2).unwrap().alloc().unwrap()
}

/// Both planes survive a copy between pitches and the download, without the padding, and all the
/// memory is released once.
#[test]
fn copies_both_planes_between_pitches() {
	let device = Mock::new();
	let size = Size::new(6, 4);
	let (packed, padded) = picture(size, 10, 0);
	let source = device.wrap(size, 10, padded);
	assert_eq!(download(&source).unwrap(), packed);

	let mut copy = allocate(&device, size);
	assert_eq!((copy.pitch(), copy.size()), (256, size));
	copy.copy_from(&source).unwrap();
	drop(source);
	assert_eq!(download(&copy).unwrap(), packed);

	let mut uploaded = allocate(&device, size);
	uploaded.upload(&packed).unwrap();
	assert_eq!(download(&uploaded).unwrap(), packed);
	drop((copy, uploaded));
	assert_eq!(device.live(), 0);
}

#[test]
fn copy_refuses_another_size_or_context() {
	let device = Mock::new();
	let mut buffer = allocate(&device, Size::new(4, 4));
	for source in [
		allocate(&device, Size::new(4, 2)),
		allocate(&Mock::other(), Size::new(4, 4)),
	] {
		assert!(matches!(buffer.copy_from(&source), Err(Error::Invalid(_))));
	}
}

/// Nothing reads past a slice that is too short, or drops samples from one too long.
#[test]
fn upload_takes_exactly_one_picture() {
	let mut buffer = allocate(&Mock::new(), Size::new(4, 4));
	for len in [23, 25] {
		assert!(matches!(buffer.upload(&vec![0; len]), Err(Error::Invalid(_))));
	}
}

/// Each driver failure comes back naming its call.
#[test]
fn failed_calls_are_reported() {
	let device = Mock::new();
	let size = Size::new(4, 4);
	let source = allocate(&device, size);
	let mut copy = allocate(&device, size);
	for call in ["bind", "copy"] {
		lock(&device.memory).fail.push(call);
		let error = copy.copy_from(&source).unwrap_err();
		assert_eq!(error.to_string(), format!("{call}: CUDA_ERROR_UNKNOWN"));
		lock(&device.memory).fail.push(call);
		assert!(matches!(copy.upload(&[0; 24]), Err(Error::Call { call: failed, .. }) if failed == call));
		lock(&device.memory).fail.push(call);
		assert!(matches!(download(&copy), Err(Error::Call { call: failed, .. }) if failed == call));
		copy.copy_from(&source).unwrap();
	}
	lock(&device.memory).fail.push("alloc");
	assert!(Buffers::new(&device.shared(), size, 2).unwrap().alloc().is_err());
}

#[test]
fn leaks_device_memory_on_synchronization_failure() {
	let device = Mock::new();
	let size = Size::new(4, 4);
	let pool = Buffers::new(&device.shared(), size, 2).unwrap();
	let mut destination = pool.alloc().unwrap();
	let source = device.wrap(size, 4, vec![1; 24]);
	let mut upload = pool.alloc().unwrap();
	let downloaded = pool.alloc().unwrap();

	lock(&device.memory).fail.extend(["synchronize"; 3]);
	for result in [
		destination.copy_from(&source),
		upload.upload(&[0; 24]),
		download(&downloaded).map(drop),
	] {
		assert!(matches!(
			result,
			Err(Error::Call {
				call: "synchronize",
				..
			})
		));
	}
	for buffer in [&destination, &source, &upload, &downloaded] {
		assert!(matches!(download(buffer), Err(Error::Invalid(_))));
	}
	assert!(matches!(upload.upload(&[0; 24]), Err(Error::Invalid(_))));
	drop((destination, source, upload, downloaded));
	assert!(pool.alloc().unwrap().check_usable().is_ok());
	assert_eq!(lock(&device.memory).allocated, 5, "no retired allocation was recycled");
	drop(pool);
	assert_eq!(device.live(), 4, "all four owners outlive the pool");
}

#[test]
fn raw_memory_must_hold_nv12() {
	let raw = Raw {
		address: 1 << 40,
		size: Size::new(64, 32),
		pitch: 64,
	};
	raw.check().unwrap();
	let refused = [
		Raw { address: 0, ..raw },
		Raw { pitch: 63, ..raw },
		Raw {
			size: Size::new(0, 32),
			..raw
		},
		Raw {
			size: Size::new(63, 32),
			..raw
		},
		Raw {
			size: Size::new(64, 31),
			..raw
		},
		// More bytes than any allocation.
		Raw {
			size: Size::new(64, u32::MAX - 1),
			pitch: u32::MAX,
			..raw
		},
	];
	for raw in refused {
		assert!(matches!(raw.check(), Err(Error::Invalid(_))), "{raw:?}");
	}
	assert!(matches!(
		Layout::new(Size::new(u32::MAX - 1, 2)),
		Err(Error::Invalid(_))
	));
}

/// Dropped buffers are reused while their pool lives, and freed once it is gone, from any thread.
#[test]
fn buffers_recycle_until_their_pool_drops() {
	let device = Mock::new();
	let buffers = Buffers::new(&device.shared(), Size::new(4, 4), 2).unwrap();
	let (first, second) = (buffers.alloc().unwrap(), buffers.alloc().unwrap());
	assert_ne!(first.address().unwrap(), second.address().unwrap());
	let address = first.address().unwrap();
	std::thread::spawn(move || drop(first)).join().unwrap();
	assert_eq!(buffers.alloc().unwrap().address().unwrap(), address);
	assert_eq!(lock(&device.memory).allocated, 2);

	drop(buffers);
	assert_eq!(device.live(), 1, "only the buffer still held");
	drop(second);
	assert_eq!(device.live(), 0);
}

/// A host without CUDA gets an error, where `CudaContext::new` would panic.
#[test]
#[cfg_attr(miri, ignore = "calls dlopen, which Miri cannot run")]
fn open_never_panics() {
	match open(usize::from(u8::MAX)) {
		Ok(_) => panic!("opened CUDA device 255"),
		Err(Error::Load(_) | Error::Call { .. }) => {}
		Err(other) => panic!("{other}"),
	}
}
