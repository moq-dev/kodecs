use super::*;

const BUFFERS: NonZeroU32 = NonZeroU32::new(4).unwrap();

/// Against a [`Camera`] standing in for the driver, which can misbehave.
mod mocked {
	use super::*;
	use crate::v4l2::mock::camera::{Camera, BUFFER_LEN, IMAGE_LEN};

	fn stream(camera: &Camera, timeout: Duration) -> Stream {
		Stream::new(&camera.device(), BUFFERS, Some(timeout)).expect("start")
	}

	/// More damaged frames in a row than there are buffers, so each must go back
	/// to the driver for a good one to arrive.
	#[test]
	fn damaged_frames_are_skipped_and_counted() {
		let camera = Camera::new();
		let mut stream = stream(&camera, Duration::from_secs(60));

		let (_, meta) = stream.next_frame().expect("a good frame");
		assert_eq!(meta.sequence, 0);
		assert_eq!(stream.damaged_frames(), 0);

		camera.damage(9);
		let (frame, meta) = stream.next_frame().expect("the good frame after the damaged ones");
		assert_eq!(meta.sequence, 10);
		assert!(!meta.flags.contains(Flags::ERROR));
		// The camera writes each frame's sequence into its buffer.
		assert_eq!(frame[0], 10);
		assert_eq!(stream.damaged_frames(), 9);
	}

	/// The camera always has another damaged frame ready, so only the deadline
	/// can end the wait, and a retry must pick up where it left off.
	#[test]
	fn only_damaged_frames_time_out() {
		let camera = Camera::new();
		for timeout in [Duration::ZERO, Duration::from_micros(1), Duration::from_millis(1)] {
			camera.damage(usize::MAX);
			let mut stream = stream(&camera, timeout);
			for _ in 0..3 {
				let before = stream.damaged_frames();
				let err = stream.next_frame().map(drop).unwrap_err();
				assert_eq!(err.kind(), io::ErrorKind::TimedOut);
				assert!(stream.damaged_frames() > before);
			}
			camera.damage(0);
			stream.next_frame().expect("a good frame after the timeouts");
		}
	}

	#[test]
	fn a_timeout_past_the_clock_waits() {
		let camera = Camera::new();
		stream(&camera, Duration::MAX).next_frame().expect("a frame");
	}

	#[test]
	fn a_frame_is_only_the_bytes_the_driver_wrote() {
		let camera = Camera::new();
		let mut stream = stream(&camera, Duration::ZERO);
		for len in [1, IMAGE_LEN, BUFFER_LEN] {
			camera.report(len);
			assert_eq!(stream.next_frame().unwrap().0.len(), len as usize);
		}
	}

	/// Only a raw image has a size to fall back on.
	#[test]
	fn an_unreported_size_is_the_raw_formats() {
		let camera = Camera::new();
		camera.report(0);
		let compressed = description::Flags::COMPRESSED.bits();
		for (flags, len) in [(Some(0), IMAGE_LEN), (Some(compressed), 0), (None, 0)] {
			camera.describe(flags);
			let mut stream = stream(&camera, Duration::ZERO);
			assert_eq!(stream.next_frame().unwrap().0.len(), len as usize, "{flags:?}");
		}
	}

	/// More such frames than there are buffers, so each must go back to the
	/// driver for a good one to arrive.
	#[test]
	fn a_frame_larger_than_its_buffer_fails() {
		let camera = Camera::new();
		let mut stream = stream(&camera, Duration::ZERO);
		camera.report(BUFFER_LEN + 1);
		for _ in 0..9 {
			let err = stream.next_frame().map(drop).unwrap_err();
			assert_eq!(err.kind(), io::ErrorKind::InvalidData);
		}
		camera.report(IMAGE_LEN);
		stream.next_frame().expect("a good frame after the bad ones");
	}

	/// The camera refuses to free buffers it still holds, as a start that failed
	/// without STREAMOFF would leave them.
	#[test]
	fn a_failed_start_frees_the_queue() {
		let camera = Camera::new();
		let device = camera.device();
		camera.stick(true);
		let err = Stream::new(&device, BUFFERS, None).map(drop).unwrap_err();
		assert_eq!(err.raw_os_error(), Some(libc::EIO));
		camera.stick(false);
		let mut stream = Stream::new(&device, BUFFERS, None).expect("start again");
		stream.next_frame().expect("a frame");
	}
}

/// Against the kernel's `vivid` virtual driver, which nightly loads with
/// `modprobe vivid`; run with `just v4l2`.
mod vivid {
	use super::*;

	const FRAMES: usize = 8;

	fn stream(device: &Device) -> Stream {
		Stream::new(device, BUFFERS, Some(Duration::from_secs(2))).expect("start")
	}

	fn capture(stream: &mut Stream, size: u32) {
		for _ in 0..FRAMES {
			let (frame, _) = stream.next_frame().expect("capture a frame");
			assert_eq!(frame.len(), size as usize);
		}
	}

	/// The mapping is whole pages, so an image that isn't leaves a stale tail.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_returns_whole_images() {
		let device = crate::io::vivid_node();
		let first = device.formats().next().expect("vivid lists formats").unwrap();
		let format = device.set_format(&crate::Format::new(320, 180, first.fourcc)).unwrap();
		assert_ne!(format.size % 4096, 0, "{format}");
		assert_eq!(unreported_len(&device).unwrap(), format.size);
		capture(&mut stream(&device), format.size);
	}

	/// A wait shorter than a frame makes most dequeues fail; a retry must
	/// neither queue a buffer twice (EINVAL) nor lose one.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_retries_a_timed_out_dequeue() {
		let device = crate::io::vivid_node();
		// Under a millisecond, which must still sleep and not spin.
		let mut stream = Stream::new(&device, BUFFERS, Some(Duration::from_micros(500))).expect("start");
		let (mut frames, mut timeouts) = (0, 0);
		while frames < FRAMES {
			match stream.next_frame() {
				Ok(_) => frames += 1,
				Err(err) if err.kind() == io::ErrorKind::TimedOut => timeouts += 1,
				Err(err) => panic!("after {frames} frames and {timeouts} timeouts: {err}"),
			}
		}
		assert!(timeouts > 0, "no dequeue timed out, so no retry was exercised");
	}

	/// A second stream on a held queue would replace the first's buffers; it
	/// must fail instead, and succeed once the first drops.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn a_held_queue_refuses_a_second_stream() {
		let device = crate::io::vivid_node();
		let size = device.format().unwrap().size;
		let mut first = stream(&device);
		let second = Stream::new(&device, BUFFERS, None).map(drop);
		assert_eq!(second.unwrap_err().kind(), io::ErrorKind::ResourceBusy);

		capture(&mut first, size);
		drop(first);
		capture(&mut stream(&device), size);
	}
}
