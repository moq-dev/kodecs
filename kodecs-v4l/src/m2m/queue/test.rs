//! Against a mock codec, which can do what `vicodec` can't: split planes, put
//! headers ahead of them, and misbehave.

use std::time::Duration;

use super::super::{Decoder, Encoder};
use super::*;
use crate::v4l2::mock::codec::{Codec, Fault, HEADER};

const BUFFERS: NonZeroU32 = NonZeroU32::new(3).unwrap();

fn seconds(sec: i64) -> Timestamp {
	Timestamp { sec: sec as _, usec: 5 }
}

/// Both queues of a codec, started.
fn started(codec: &Codec) -> (Encoder, Output, Capture) {
	let encoder = Encoder::new(&codec.device()).unwrap();
	let mut output = encoder.output(BUFFERS).unwrap();
	let mut capture = encoder.capture(BUFFERS).unwrap();
	output.start().unwrap();
	capture.start().unwrap();
	(encoder, output, capture)
}

/// Queues a buffer whose every plane is `len` bytes of `fill`.
fn feed(output: &mut Output, fill: u8, len: usize) {
	while output.reclaim().unwrap().is_some() {}
	let mut buffer = output.buffer().expect("a free buffer");
	let planes = buffer.planes();
	for plane in 0..planes {
		buffer.plane_mut(plane).unwrap()[..len].fill(fill);
	}
	buffer.queue(&vec![len; planes], seconds(fill.into())).unwrap();
}

/// What [`Capture::dequeue`] returned, without its loan: the timestamp, flags, and
/// each plane.
#[derive(Debug, PartialEq)]
enum Got {
	Frame(Timestamp, Flags, Vec<Vec<u8>>),
	Empty,
	Ended,
}

fn take(capture: &mut Capture) -> Got {
	match capture.dequeue().unwrap() {
		Dequeue::Frame(frame) => {
			let metadata = frame.metadata();
			let planes = (0..frame.planes()).map(|plane| frame.plane(plane).unwrap().to_vec());
			let flags = metadata.flags - Flags::TIMESTAMP_COPY;
			Got::Frame(metadata.timestamp, flags, planes.collect())
		}
		Dequeue::Empty => Got::Empty,
		Dequeue::Ended => Got::Ended,
	}
}

fn frame(fill: u8, len: usize, planes: usize) -> Got {
	Got::Frame(seconds(fill.into()), Flags::empty(), vec![vec![fill; len]; planes])
}

/// Far more frames than buffers, so each side must keep giving them back.
#[test]
fn frames_flow_through_every_buffer() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	for fill in 1..=20 {
		feed(&mut output, fill, 100 + usize::from(fill));
		assert_eq!(take(&mut capture), frame(fill, 100 + usize::from(fill), 1));
		assert_eq!(take(&mut capture), Got::Empty);
	}
}

/// Each plane is its own mapping, and the header ahead of its payload is skipped.
#[test]
fn split_planes_skip_their_headers() {
	let codec = Codec::new();
	codec.state().output.planes = vec![4096, 2048, 1024];
	codec.state().capture.planes = vec![4224, 2176, 1152];
	codec.state().header = 128;
	let (_encoder, mut output, mut capture) = started(&codec);

	let mut buffer = output.buffer().unwrap();
	assert_eq!(buffer.planes(), 3);
	for (plane, len) in [4096, 2048, 1024].into_iter().enumerate() {
		let bytes = buffer.plane_mut(plane).unwrap();
		assert_eq!(bytes.len(), len);
		bytes.fill(plane as u8);
	}
	assert!(buffer.plane_mut(3).is_none());
	buffer.queue(&[4096, 10, 1024], seconds(1)).unwrap();

	let Dequeue::Frame(frame) = capture.dequeue().unwrap() else {
		panic!("no frame");
	};
	assert_eq!(frame.planes(), 3);
	for (plane, len) in [4096, 10, 1024].into_iter().enumerate() {
		let bytes = frame.plane(plane).unwrap();
		assert_eq!(bytes.len(), len);
		assert!(bytes.iter().all(|byte| *byte == plane as u8 && *byte != HEADER));
	}
	assert!(frame.plane(3).is_none());
}

/// A driver that writes less than its header leaves no payload, not a panic.
#[test]
fn a_payload_shorter_than_its_header_is_empty() {
	let codec = Codec::new();
	codec.state().header = 128;
	codec.state().fault = Some(Fault::Used(16));
	let (_encoder, mut output, mut capture) = started(&codec);
	feed(&mut output, 1, 100);
	assert_eq!(take(&mut capture), frame(1, 0, 1));
}

/// The frame borrows the queue, and goes back to the driver as soon as it drops,
/// so a wait never starves the codec of its last buffer.
#[test]
fn a_dropped_frame_goes_straight_back() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	feed(&mut output, 1, 1);
	let dequeued = capture.dequeue().unwrap();
	assert_eq!(codec.state().capture.queued.len(), 2);
	drop(dequeued);
	assert_eq!(codec.state().capture.queued.len(), 3);
}

/// A drop can't report that the driver refused a buffer, so the next call does,
/// for as long as it goes on.
#[test]
fn a_refused_return_surfaces_on_the_next_dequeue() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	feed(&mut output, 1, 1);
	let dequeued = capture.dequeue().unwrap();
	codec.state().refuse = true;
	drop(dequeued);
	for _ in 0..2 {
		assert_eq!(capture.dequeue().map(drop).unwrap_err().raw_os_error(), Some(libc::EIO));
	}
	codec.state().refuse = false;
	assert_eq!(take(&mut capture), Got::Empty);
	assert_eq!(codec.state().capture.queued.len(), 3);
}

/// A failed frame keeps its timestamp, which says what was lost.
#[test]
fn a_damaged_frame_is_flagged() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	codec.state().flags = Flags::ERROR.bits();
	feed(&mut output, 7, 3);
	assert_eq!(
		take(&mut capture),
		Got::Frame(seconds(7), Flags::ERROR, vec![vec![7; 3]])
	);
	feed(&mut output, 8, 3);
	assert_eq!(take(&mut capture), frame(8, 3, 1));
}

/// More bytes than the buffer holds would read past the mapping.
#[test]
fn a_frame_larger_than_its_buffer_fails() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	for used in [4097, u32::MAX] {
		codec.state().fault = Some(Fault::Used(used));
		feed(&mut output, 1, 1);
		let err = capture.dequeue().map(drop).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidData);
	}
	feed(&mut output, 2, 1);
	assert_eq!(take(&mut capture), frame(2, 1, 1));
	assert_eq!(codec.state().capture.queued.len(), 3);
}

/// A driver can name any buffer, and the arena must not index past its own.
#[test]
fn a_buffer_the_driver_does_not_hold_is_refused() {
	let codec = Codec::new();
	let (_encoder, mut output, mut capture) = started(&codec);
	for index in [3, u32::MAX] {
		codec.state().fault = Some(Fault::Index(index));
		feed(&mut output, 1, 1);
		let err = capture.dequeue().map(drop).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidData);
	}
	feed(&mut output, 2, 1);
	assert_eq!(take(&mut capture), frame(2, 1, 1));
}

/// No slice of a buffer may exist while the driver holds it, nor may the driver
/// get it twice.
#[test]
fn a_queued_buffer_is_out_of_reach() {
	let codec = Codec::new();
	let handle = codec.device().handle();
	let mut arena = Arena::new(&handle, Type::OutputMplane, BUFFERS).unwrap();
	arena.queue(0, &[1], Timestamp::default()).unwrap();
	assert!(arena.plane(0, 0).is_none());
	assert!(arena.plane_mut(0, 0).is_none());
	assert!(arena.plane_mut(1, 0).is_some());
	assert_eq!(
		arena.queue(0, &[1], Timestamp::default()).unwrap_err().kind(),
		io::ErrorKind::InvalidInput
	);

	// Given back, it is in reach again, and the driver can't return it twice.
	let mut capture = Arena::new(&handle, Type::CaptureMplane, BUFFERS).unwrap();
	capture.queue_free().unwrap();
	capture.start().unwrap();
	arena.start().unwrap();
	assert_eq!(arena.dequeue().unwrap().index, 0);
	assert!(arena.plane_mut(0, 0).is_some());
	assert_eq!(capture.dequeue().unwrap().index, 0);
	assert!(capture.plane(0, 0).is_some());
	codec.state().fault = Some(Fault::Index(0));
	arena.queue(1, &[1], Timestamp::default()).unwrap();
	let err = capture.dequeue().map(drop).unwrap_err();
	assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

/// A wrong length fails without losing the buffer.
#[test]
fn an_output_buffer_checks_what_it_holds() {
	let codec = Codec::new();
	codec.state().output.planes = vec![4096, 64];
	codec.state().capture.planes = vec![4096, 64];
	let (_encoder, mut output, _capture) = started(&codec);
	// One byte, once cut to the kernel's 32 bits.
	let wraps = usize::try_from((1u64 << 32) + 1).unwrap_or(usize::MAX);
	for used in [
		&[][..],
		&[1],
		&[1, 0],
		&[0, 1],
		&[4097, 1],
		&[1, 65],
		&[1, 1, 1],
		&[usize::MAX, 1],
		&[wraps, 1],
	] {
		for _ in 0..4 {
			let err = output.buffer().unwrap().queue(used, seconds(1)).unwrap_err();
			assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{used:?}");
		}
	}
	// One dropped unqueued is free too.
	let _ = output.buffer().unwrap();
	assert_eq!(output.queued(), 0);
	output.buffer().unwrap().queue(&[4096, 64], seconds(1)).unwrap();
	assert_eq!(output.queued(), 1);
}

/// The codec has every output buffer until it is reclaimed.
#[test]
fn output_buffers_run_out() {
	let codec = Codec::new();
	let encoder = Encoder::new(&codec.device()).unwrap();
	let mut output = encoder.output(BUFFERS).unwrap();
	for fill in 0..3 {
		feed(&mut output, fill, 1);
	}
	assert!(output.buffer().is_none());
	output.start().unwrap();
	assert!(output.reclaim().unwrap().is_none());

	let mut capture = encoder.capture(BUFFERS).unwrap();
	capture.start().unwrap();
	assert!(output.buffer().is_none());
	assert_eq!(output.reclaim().unwrap().unwrap().timestamp, seconds(0));
	assert!(output.buffer().is_some());
}

/// The kernel fails a dequeue from a queue that never started.
#[test]
fn a_stopped_queue_is_empty() {
	let codec = Codec::new();
	let encoder = Encoder::new(&codec.device()).unwrap();
	let mut output = encoder.output(BUFFERS).unwrap();
	let mut capture = encoder.capture(BUFFERS).unwrap();
	assert!(output.reclaim().unwrap().is_none());
	assert_eq!(take(&mut capture), Got::Empty);
}

/// However a drain ends, on its last frame or on a buffer with none, every frame
/// comes out before `Ended`, which repeats until the codec resumes.
#[test]
fn a_drain_returns_every_frame_then_ends() {
	for late in [false, true] {
		let codec = Codec::new();
		let (encoder, mut output, mut capture) = started(&codec);
		for fill in 0..3 {
			feed(&mut output, fill, 1);
		}
		if late {
			for fill in 0..3 {
				assert_eq!(take(&mut capture), frame(fill, 1, 1));
			}
		}
		encoder.drain().unwrap();
		if !late {
			for fill in 0..3 {
				assert_eq!(take(&mut capture), frame(fill, 1, 1), "late {late}");
			}
		}
		assert_eq!(take(&mut capture), Got::Ended);
		assert_eq!(take(&mut capture), Got::Ended);

		// A drained codec takes no more until it resumes.
		feed(&mut output, 9, 1);
		assert_eq!(take(&mut capture), Got::Ended);
		encoder.resume().unwrap();
		assert_eq!(take(&mut capture), frame(9, 1, 1));
		assert_eq!(take(&mut capture), Got::Empty);
	}
}

/// The last frame of a drain may carry the LAST flag itself.
#[test]
fn a_last_frame_is_still_a_frame() {
	let codec = Codec::new();
	let encoder = Encoder::new(&codec.device()).unwrap();
	let mut output = encoder.output(BUFFERS).unwrap();
	let mut capture = encoder.capture(NonZeroU32::MIN).unwrap();
	output.start().unwrap();
	capture.start().unwrap();
	// One capture buffer, so the second frame waits for the drain.
	feed(&mut output, 1, 1);
	feed(&mut output, 2, 1);
	encoder.drain().unwrap();
	assert_eq!(
		encoder.resume().unwrap_err().kind(),
		io::ErrorKind::ResourceBusy,
		"the drain has not ended"
	);
	assert_eq!(take(&mut capture), frame(1, 1, 1));
	assert_eq!(take(&mut capture), Got::Frame(seconds(2), Flags::LAST, vec![vec![2]]));
	assert_eq!(take(&mut capture), Got::Ended);
}

/// Stopping takes back every buffer, whoever held it, and abandons a drain.
#[test]
fn stopping_returns_every_buffer() {
	let codec = Codec::new();
	let (encoder, mut output, mut capture) = started(&codec);
	capture.stop().unwrap();
	for fill in 0..3 {
		feed(&mut output, fill, 1);
	}
	assert!(output.buffer().is_none());
	output.stop().unwrap();
	assert_eq!(output.queued(), 0);

	output.start().unwrap();
	capture.start().unwrap();
	encoder.drain().unwrap();
	assert_eq!(take(&mut capture), Got::Ended);
	capture.stop().unwrap();
	capture.start().unwrap();
	feed(&mut output, 5, 1);
	assert_eq!(take(&mut capture), frame(5, 1, 1));
}

/// Dropping a queue frees it, even one that still holds buffers: the mock fails a
/// REQBUFS on a queue still streaming.
#[test]
fn a_dropped_queue_can_be_replaced() {
	let codec = Codec::new();
	let device = codec.device();
	let decoder = Decoder::new(&device).unwrap();
	let mut output = decoder.output(BUFFERS).unwrap();
	output.start().unwrap();
	let mut capture = decoder.capture(BUFFERS).unwrap();
	capture.start().unwrap();
	assert_eq!(
		decoder.capture(BUFFERS).map(drop).unwrap_err().kind(),
		io::ErrorKind::ResourceBusy
	);

	drop(capture);
	codec.state().capture.planes = vec![8192, 8192];
	codec.state().output.planes = vec![4096, 1];
	let mut capture = decoder.capture(BUFFERS).unwrap();
	capture.start().unwrap();
	assert_eq!(capture.arena.planes(0), 2);
	drop(output);
	let mut output = decoder.output(BUFFERS).unwrap();
	output.start().unwrap();
	feed(&mut output, 1, 1);
	assert_eq!(take(&mut capture), frame(1, 1, 2));
	assert!(decoder
		.wait(super::super::Ready::CAPTURE, Duration::ZERO)
		.unwrap()
		.is_empty());
}
