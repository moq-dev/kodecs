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

#[test]
fn leaks_only_the_device_on_a_failed_pinned_slice_upload() {
	for call in ["copy", "synchronize_default"] {
		let device = Mock::new();
		let mut host = pinned(&device, &[7; 24]);
		let mut buffer = allocate(&device, Size::new(4, 4));
		// Refuse asynchronous submission as well, so switching just the wait cannot pass this test.
		lock(&device.memory).fail.extend(["copy_async", call]);
		let result = buffer.upload(host.as_slice().unwrap());
		assert!(matches!(result, Err(Error::Call { call: failed, .. }) if failed == call));
		assert!(matches!(buffer.address(), Err(Error::Invalid(_))));
		host.as_mut_slice().unwrap().fill(0);
		drop((buffer, host));
		assert_eq!((live_pinned(&device), device.live()), (0, 1));
	}
}

/// Each driver failure comes back naming its call.
#[test]
fn failed_calls_are_reported() {
	let device = Mock::new();
	let size = Size::new(4, 4);
	let source = allocate(&device, size);
	let mut copy = allocate(&device, size);
	// A failed bind, before the synchronous copy starts, leaves the buffer usable.
	lock(&device.memory).fail.push("bind");
	assert!(matches!(copy.upload(&[0; 24]), Err(Error::Call { call: "bind", .. })));
	copy.upload(&[0; 24]).unwrap();
	for call in ["bind", "copy"] {
		lock(&device.memory).fail.push(call);
		let error = copy.copy_from(&source).unwrap_err();
		assert_eq!(error.to_string(), format!("{call}: CUDA_ERROR_UNKNOWN"));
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
		Raw {
			address: u64::MAX,
			..raw
		},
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

fn pinned(device: &Arc<Mock>, bytes: &[u8]) -> Pinned {
	pinned_size(device, Size::new(4, 4), bytes)
}

fn pinned_size(device: &Arc<Mock>, size: Size, bytes: &[u8]) -> Pinned {
	let mut pinned = Pinned::with_device(device.shared(), size).unwrap();
	pinned.as_mut_slice().unwrap().copy_from_slice(bytes);
	pinned
}

/// Page-locked memory not yet freed.
fn live_pinned(device: &Mock) -> usize {
	lock(&device.memory).pinned.len()
}

fn events(device: &Mock) -> usize {
	lock(&device.memory).events.len()
}

fn created_events(device: &Mock) -> usize {
	lock(&device.memory).created_events
}

/// Pinned copies return before they are done, and whatever uses either end next waits.
#[test]
fn pinned_copies_round_trip() {
	let device = Mock::new();
	let size = Size::new(6, 4);
	let (packed, _) = picture(size, 6, 0);
	let source = pinned_size(&device, size, &packed);
	let mut target = Pinned::with_device(device.shared(), size).unwrap();
	assert_eq!(
		target.as_slice().unwrap(),
		vec![0; packed.len()],
		"fresh memory is zeroed"
	);

	let mut buffer = allocate(&device, size);
	for _ in 0..3 {
		buffer.upload_pinned(&source).unwrap();
		buffer.download_pinned(&mut target).unwrap();
		assert_eq!(events(&device), 1, "only the last copy is pending");
	}
	assert_eq!(target.as_slice().unwrap(), packed);
	assert_eq!(events(&device), 0);

	// The device side waits for one too, and either end may drop first.
	buffer.upload_pinned(&source).unwrap();
	assert_eq!(download(&buffer).unwrap(), packed);
	buffer.download_pinned(&mut target).unwrap();
	drop(buffer);
	assert_eq!((events(&device), device.live()), (0, 0));
	drop((source, target));
	assert_eq!(live_pinned(&device), 0);
}

#[test]
fn unusable_pinned_memory_is_refused() {
	let device = Mock::new();
	let empty = Pinned::with_device(device.shared(), Size::new(0, 0));
	assert!(matches!(empty, Err(Error::Invalid(_))));
	for call in ["bind", "alloc_host"] {
		lock(&device.memory).fail.push(call);
		let refused = Pinned::with_device(device.shared(), Size::new(4, 4));
		assert!(matches!(refused, Err(Error::Call { call: failed, .. }) if failed == call));
	}
	let mut buffer = allocate(&device, Size::new(4, 4));
	for (owner, size) in [
		(&device, Size::new(4, 2)),
		(&device, Size::new(6, 2)),
		(&Mock::other(), Size::new(4, 4)),
	] {
		let mut host = Pinned::with_device(owner.shared(), size).unwrap();
		assert!(matches!(buffer.upload_pinned(&host), Err(Error::Invalid(_))));
		assert!(matches!(buffer.download_pinned(&mut host), Err(Error::Invalid(_))));
	}
	assert_eq!((events(&device), live_pinned(&device)), (0, 0));
}

/// A copy that never started costs nothing: both ends can be used again.
#[test]
fn a_refused_pinned_copy_can_be_tried_again() {
	let device = Mock::new();
	let mut host = pinned(&device, &[7; 24]);
	let mut buffer = allocate(&device, Size::new(4, 4));
	for call in ["bind", "create_event", "copy"] {
		lock(&device.memory).fail.push(call);
		let refused = buffer.upload_pinned(&host);
		assert!(matches!(refused, Err(Error::Call { call: failed, .. }) if failed == call));
		buffer.upload_pinned(&host).unwrap();
		buffer.download(&mut Vec::new()).unwrap();
		lock(&device.memory).fail.push(call);
		assert!(buffer.download_pinned(&mut host).is_err());
		assert_eq!(host.as_slice().unwrap(), [7; 24]);
	}
	drop((buffer, host));
	assert_eq!((events(&device), device.live(), live_pinned(&device)), (0, 0, 0));
}

/// Losing track of a queued copy retires both of its ends, whichever is waited on, and the driver may
/// still use them, so they leak.
#[test]
fn leaks_both_ends_of_a_failed_pinned_copy() {
	for (call, wait) in [
		("record_event", 0),
		("synchronize_event", 0),
		("synchronize_event", 1),
		("synchronize_event", 2),
	] {
		let device = Mock::new();
		let mut host = pinned(&device, &[7; 24]);
		let mut buffer = allocate(&device, Size::new(4, 4));
		lock(&device.memory).fail.push(call);
		let failed = buffer.upload_pinned(&host).and_then(|()| match wait {
			0 => host.as_slice().map(drop),
			1 => buffer.download(&mut Vec::new()),
			// Reusing an end waits for the copy before.
			_ => buffer.download_pinned(&mut host),
		});
		assert!(matches!(failed, Err(Error::Call { call: failed, .. }) if failed == call));

		// The wait would succeed now, but the failure is final.
		for refused in [
			host.as_slice().map(drop),
			host.as_mut_slice().map(drop),
			buffer.address().map(drop),
			buffer.wait_stream(Stream::DEFAULT),
			buffer.upload_pinned(&host),
			buffer.download_pinned(&mut host),
			pinned(&device, &[0; 24])
				.as_slice()
				.and_then(|bytes| buffer.upload(bytes)),
		] {
			assert!(matches!(refused, Err(Error::Invalid(_))), "{call}: {refused:?}");
		}
		drop((buffer, host));
		assert_eq!((device.live(), live_pinned(&device)), (1, 1), "{call}");
		assert_eq!(events(&device), 0);
	}
}

/// Dropping an end is the last chance to wait, and leaks both when that fails.
#[test]
fn leaks_on_a_failed_wait_while_dropping() {
	for host_first in [false, true] {
		let device = Mock::new();
		let host = pinned(&device, &[7; 24]);
		let mut buffer = allocate(&device, Size::new(4, 4));
		buffer.upload_pinned(&host).unwrap();
		lock(&device.memory).fail.push("synchronize_event");
		match host_first {
			true => drop((host, buffer)),
			false => drop((buffer, host)),
		}
		assert_eq!((device.live(), live_pinned(&device)), (1, 1));
	}
}

/// Threads that wait for one failed copy at once all see it fail: none gets to wait again.
#[test]
fn leaks_on_a_failure_every_thread_sees() {
	for _ in 0..20 {
		let device = Mock::new();
		let host = pinned(&device, &[7; 24]);
		let mut buffer = allocate(&device, Size::new(4, 4));
		buffer.upload_pinned(&host).unwrap();
		lock(&device.memory).fail.push("synchronize_event");
		std::thread::scope(|scope| {
			for _ in 0..2 {
				scope.spawn(|| buffer.address().unwrap_err());
				scope.spawn(|| host.as_slice().map(drop).unwrap_err());
			}
		});
		drop((buffer, host));
		assert_eq!((device.live(), live_pinned(&device)), (1, 1));
	}
}

/// Wider arithmetic checks both the packed and the driver-aligned layouts,
/// including hosts on which even adding the chroma rows can overflow.
#[test]
fn oracle_layout() {
	let sides = [
		0,
		1,
		2,
		254,
		256,
		258,
		32768,
		65536,
		1 << 31,
		u32::MAX - 255,
		u32::MAX - 1,
		u32::MAX,
	];
	for w in sides {
		for h in sides {
			let size = Size::new(w, h);
			for supplied in [None, Some(w), Some(1), Some(u32::MAX)] {
				let pitch = supplied.map_or_else(|| u128::from(w).div_ceil(256) * 256, u128::from);
				let bytes = pitch * u128::from(h) * 3 / 2;
				for limit in [i32::MAX as u64, i64::MAX as u64] {
					let fits = w != 0
						&& h != 0 && w % 2 == 0
						&& h % 2 == 0 && pitch >= w.into()
						&& pitch <= u32::MAX.into()
						&& bytes <= limit.into();
					let expected = fits.then_some((pitch as u32, bytes as u64));
					assert_eq!(crate::api::layout(w, h, supplied, limit).ok(), expected);
					if limit == isize::MAX as u64 && supplied.is_none() {
						assert_eq!(Layout::new(size).ok().map(|l| (l.pitch, l.len as u64)), expected);
					}
				}
			}
		}
	}
}

/// Pooled events recycle once synchronized, return immediately when dropped unused, and destroy
/// themselves cleanly if a lease outlives its pool.
#[test]
fn event_pool_recycles_and_handles_outliving_leases() {
	let device = Mock::new();
	let other = Mock::other();
	let pool = EventPool::new(&device.shared(), 2).unwrap();
	assert_eq!((created_events(&device), events(&device)), (2, 2));

	// Dropping an unrecorded lease returns it immediately without synchronizing.
	let unused = pool.take();
	drop(unused);
	assert_eq!((created_events(&device), events(&device)), (2, 2));

	// Recycle both slots across multiple rounds with consumer stream waits and context switches.
	for _ in 0..4 {
		let mut first = pool.take();
		let mut second = pool.take();
		other.bind().unwrap();
		// SAFETY: PER_THREAD exists in every context.
		unsafe {
			first.record(Stream::PER_THREAD).unwrap();
			second.record(Stream::PER_THREAD).unwrap();
		}
		other.bind().unwrap();
		first.order(Stream::DEFAULT).unwrap();
		first.order(Stream::PER_THREAD).unwrap();
		other.bind().unwrap();
		first.synchronize().unwrap();
		second.synchronize().unwrap();
		drop((first, second));
		assert_eq!((created_events(&device), events(&device)), (2, 2));
	}

	// A lease that outlives its pool destroys its event cleanly once synchronized.
	let mut outliving = pool.take();
	drop(pool);
	assert_eq!(events(&device), 1, "the idle event dropped with the pool");
	// SAFETY: PER_THREAD exists in every context.
	unsafe { outliving.record(Stream::PER_THREAD).unwrap() };
	outliving.order(Stream::DEFAULT).unwrap();
	outliving.synchronize().unwrap();
	drop(outliving);
	device.assert_released();
}

#[test]
#[should_panic(expected = "re-recorded an event that is not idle")]
fn mock_rejects_rerecording_pending_event() {
	let device = Mock::new();
	let event = Event::new(&device.shared()).unwrap();
	// SAFETY: PER_THREAD exists in every context.
	unsafe {
		event.record(Stream::PER_THREAD).unwrap();
		let _ = event.record(Stream::PER_THREAD);
	}
}

#[test]
#[should_panic(expected = "re-recorded an event that is not idle")]
fn mock_rejects_rerecording_event_with_pending_waiter() {
	let device = Mock::new();
	let event = Event::new(&device.shared()).unwrap();
	// SAFETY: PER_THREAD exists in every context.
	unsafe {
		event.record(Stream::PER_THREAD).unwrap();
		event.order(Stream::DEFAULT).unwrap();
		let _ = event.record(Stream::PER_THREAD);
	}
}

#[test]
#[should_panic(expected = "destroyed an event before its work finished")]
fn mock_rejects_destroying_pending_event_early() {
	let device = Mock::new();
	let event = Event::new(&device.shared()).unwrap();
	// SAFETY: PER_THREAD exists in every context.
	unsafe { event.record(Stream::PER_THREAD).unwrap() };
	drop(event);
}

#[test]
#[should_panic(expected = "wrong CUDA context")]
fn mock_rejects_event_used_from_wrong_context() {
	let device = Mock::new();
	let other = Mock::other();
	device.bind().unwrap();
	// SAFETY: `device` is current; raw handle is destroyed after the panic is verified or on unwind.
	let raw = unsafe { device.create_event().unwrap() };
	other.bind().unwrap();
	// SAFETY: deliberately calling `record_event` with `other`'s context current.
	let _ = unsafe { device.record_event(raw, Stream::PER_THREAD) };
}

#[test]
#[should_panic(expected = "unknown event or one from another CUDA context")]
fn mock_rejects_event_passed_to_other_device() {
	let device = Mock::new();
	let other = Mock::other();
	device.bind().unwrap();
	// SAFETY: `device` is current.
	let raw = unsafe { device.create_event().unwrap() };
	other.bind().unwrap();
	// SAFETY: deliberately passing `device`'s event handle to `other`.
	let _ = unsafe { other.record_event(raw, Stream::PER_THREAD) };
}

#[test]
#[should_panic(expected = "stream from another CUDA context")]
fn mock_rejects_event_recorded_on_other_context_stream() {
	let device = Mock::new();
	let other = Mock::other();
	let other_stream = Stream::new(&other.shared()).unwrap();
	let event = Event::new(&device.shared()).unwrap();
	// SAFETY: deliberately recording `event` on `other`'s stream.
	let _ = unsafe { event.record(other_stream.raw()) };
}

#[test]
#[should_panic(expected = "allocations, pinned, streams, and events left")]
fn mock_rejects_leaked_event() {
	let device = Mock::new();
	let _event = Event::new(&device.shared()).unwrap();
	device.assert_released();
}
