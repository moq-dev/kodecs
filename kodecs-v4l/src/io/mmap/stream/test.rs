use std::time::Duration;

use super::*;

/// Against a [`Camera`] standing in for the driver, which can damage frames.
mod mocked {
	use super::*;
	use crate::v4l2::mock::Camera;

	fn stream(camera: &Camera, timeout: Duration) -> Stream<Streaming> {
		let mut stream = Stream::with_buffers(&camera.device(), Type::VideoCapture, 4).expect("allocate buffers");
		stream.set_timeout(timeout);
		stream.start().map_err(|(err, _)| err).expect("start")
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
		let (buf, meta) = stream.next_frame().expect("the good frame after the damaged ones");
		assert_eq!(meta.sequence, 10);
		assert!(!meta.flags.contains(Flags::ERROR));
		// The camera writes each frame's sequence into its buffer.
		assert_eq!(buf[0], 10);
		assert_eq!(stream.damaged_frames(), 9);

		// The count outlives a restart.
		let stream = stream.stop().map_err(|(err, _)| err).expect("stop");
		assert_eq!(stream.damaged_frames(), 9);
	}

	/// The camera always has another damaged frame ready, so only the deadline
	/// can end the wait, and a retry must pick up where it left off.
	#[test]
	fn only_damaged_frames_time_out() {
		let camera = Camera::new();
		for timeout in [Duration::ZERO, Duration::from_millis(1)] {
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
}

#[test]
fn waits_round_up_and_run_out() {
	assert_eq!(poll_timeout(Duration::ZERO), None);
	assert_eq!(poll_timeout(Duration::from_nanos(1)), Some(1));
	assert_eq!(poll_timeout(Duration::from_millis(7)), Some(7));
	assert_eq!(poll_timeout(Duration::from_micros(7001)), Some(8));
	assert_eq!(poll_timeout(Duration::MAX), Some(i32::MAX));
}

/// Against the kernel's `vivid` virtual driver, which nightly loads with
/// `modprobe vivid`; run with `just v4l2`.
mod vivid {
	use super::*;

	const FRAMES: usize = 8;

	fn stream(device: &Device, buf_type: Type) -> Stream<Stopped> {
		let mut stream = Stream::with_buffers(device, buf_type, 4).expect("allocate buffers");
		stream.set_timeout(Duration::from_secs(2));
		stream
	}

	fn capture(stream: &mut Stream<Streaming>) {
		for _ in 0..FRAMES {
			let (buf, meta) = stream.next_frame().expect("capture a frame");
			assert!(meta.bytesused > 0 && buf.len() >= meta.bytesused as usize);
		}
	}

	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_streams_however_it_starts() {
		let device = crate::io::vivid_node();
		let mut stream = stream(&device, Type::VideoCapture)
			.start()
			.map_err(|(err, _)| err)
			.expect("start");
		capture(&mut stream);
		let stopped = stream.stop().map_err(|(err, _)| err).expect("stop");
		let mut stream = stopped.start().map_err(|(err, _)| err).expect("restart");
		capture(&mut stream);
	}

	/// A wait shorter than a frame makes most dequeues fail; a retry must
	/// neither queue a buffer twice (EINVAL) nor lose one.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_retries_a_timed_out_dequeue() {
		let device = crate::io::vivid_node();
		let mut stream = stream(&device, Type::VideoCapture)
			.start()
			.map_err(|(err, _)| err)
			.expect("start");
		stream.set_timeout(Duration::from_millis(1));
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
		let first = stream(&device, Type::VideoCapture);
		let second = Stream::with_buffers(&device, Type::VideoCapture, 4).map(drop);
		assert_eq!(second.unwrap_err().kind(), io::ErrorKind::ResourceBusy);

		let mut first = first.start().map_err(|(err, _)| err).expect("start");
		capture(&mut first);
		drop(first);
		let mut again = stream(&device, Type::VideoCapture)
			.start()
			.map_err(|(err, _)| err)
			.expect("restart");
		capture(&mut again);
	}
}
