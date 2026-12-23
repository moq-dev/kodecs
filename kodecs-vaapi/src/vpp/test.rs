use super::*;
use crate::mock::{Call, Mock, State};
use crate::testing::{inode, surface_with};
use crate::{VA_FOURCC_NV12, VA_RT_FORMAT_YUV420};

/// An NV12 surface whose left half has luma `left` and right half `right`, so a crop and a scale differ.
fn split_surface(processor: &Processor, (width, height): (u32, u32), [left, right]: [u8; 2]) -> Surface<()> {
	let (w, h) = (width as usize, height as usize);
	surface_with(
		processor.display(),
		VA_FOURCC_NV12,
		VA_RT_FORMAT_YUV420,
		(width, height),
		|data, image| {
			for y in 0..h {
				let row = image.offsets[0] as usize + y * image.pitches[0] as usize;
				data[row..row + w / 2].fill(left);
				data[row + w / 2..row + w].fill(right);
			}
			for y in 0..h / 2 {
				let row = image.offsets[1] as usize + y * image.pitches[1] as usize;
				data[row..row + w].fill(128);
			}
		},
	)
}

/// Reads `frame` back and returns the luma at the middle of its left and right halves.
fn halves(frame: &ExportedFrame) -> [u8; 2] {
	let data = frame.download().expect("read the frame back").data;
	let (w, h) = (frame.width as usize, frame.height as usize);
	assert_eq!(data.len(), w * h * 3 / 2);
	[data[h / 2 * w + w / 8], data[h / 2 * w + w * 7 / 8]]
}

/// Whether every value is within 4 of the expected one.
fn near(actual: [u8; 2], expected: [u8; 2]) -> bool {
	actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) < 4)
}

/// A surface scaled by the processor exports and reads back at its new
/// size, with the picture scaled rather than cropped.
#[test]
#[ignore = "requires a VA-API render node"]
fn a_scaled_surface_reads_back_at_its_new_size() {
	let display = crate::testing::display();
	let processor = Processor::with_display(display).expect("device has no video post-processing entrypoint");

	let source = split_surface(&processor, (640, 480), [40, 200]);
	let exported = processor
		.resize(&source, (320, 240), None, None)
		.expect("scale the surface");
	assert_eq!((exported.width, exported.height), (320, 240));
	assert_eq!(exported.descriptor.fourcc, VA_FOURCC_NV12);
	let read = halves(&exported);
	assert!(near(read, [40, 200]), "read back {read:?}");
}

/// A resize writes into the surface of an output that was let go, never
/// into one still held, and keeps at most one free surface per size.
#[test]
#[ignore = "requires a VA-API render node"]
fn a_released_output_is_written_into_again() {
	let display = crate::testing::display();
	let processor = Processor::with_display(display).expect("device has no video post-processing entrypoint");
	let dark_left = split_surface(&processor, (640, 480), [40, 200]);
	let dark_right = split_surface(&processor, (640, 480), [200, 40]);
	let size = (320, 240);
	let resize = |source| processor.resize(source, size, None, None).expect("resize");

	let first = resize(&dark_left);
	let released = inode(&first.descriptor.objects[0].fd);
	drop(first);
	let held = resize(&dark_left);
	assert_eq!(
		inode(&held.descriptor.objects[0].fd),
		released,
		"the released output was not written into again"
	);

	let other = resize(&dark_right);
	assert_ne!(
		inode(&other.descriptor.objects[0].fd),
		inode(&held.descriptor.objects[0].fd),
		"an output still held was written over"
	);
	let (read, other_read) = (halves(&held), halves(&other));
	assert!(near(read, [40, 200]), "the held output now reads {read:?}");
	assert!(near(other_read, [200, 40]), "the second output reads {other_read:?}");

	drop(held);
	drop(other);
	let destinations = processor.destinations.borrow();
	let [Destination { outputs: pool, .. }] = &destinations[..] else {
		panic!("{} sizes kept for one", destinations.len());
	};
	assert_eq!(pool.allocated.get(), 2, "two outputs held at once need two surfaces");
	assert_eq!(
		pool.free.surfaces.lock().unwrap().len(),
		1,
		"one free surface is kept per size, and the other destroyed"
	);
}

/// A stream cycling a full ladder pays for each size once, while a source that never repeats a size
/// keeps only the last few, and a frame still held outlives the size it was written at.
#[test]
fn only_the_sizes_in_use_are_kept() {
	let (display, mock) = Mock::open(State::default());
	let processor = Processor::with_display(display).expect("the fake processes video");
	let source = nv12_surface(&processor, (64, 64));
	let resize = |size| processor.resize(&source, size, None, None).expect("resize");
	let made = |calls: Vec<Call>| {
		let count = |wanted: fn(&Call) -> bool| calls.iter().filter(|call| wanted(call)).count();
		(
			count(|call| matches!(call, Call::CreateContext(_))),
			count(|call| matches!(call, Call::CreateSurface(_))),
		)
	};
	let size = |n: usize| (64 * (n as u32 + 1), 64);

	mock.take_calls();
	(0..MAX_SIZES).for_each(|n| drop(resize(size(n))));
	assert_eq!(made(mock.take_calls()), (MAX_SIZES, MAX_SIZES));
	(0..3 * MAX_SIZES).for_each(|n| drop(resize(size(n % MAX_SIZES))));
	assert_eq!(made(mock.take_calls()), (0, 0), "a size in use was built again");

	let held = resize(size(0));
	(MAX_SIZES..10 * MAX_SIZES).for_each(|n| drop(resize(size(n))));
	let state = mock.state();
	// The source, the frame held, and a free surface per size.
	assert_eq!(state.live_surfaces(), 2 + MAX_SIZES);
	assert_eq!(state.live_contexts(), MAX_SIZES);
	drop(state);

	held.download().expect("read the held frame back");
	drop(held);
	assert_eq!(mock.state().live_surfaces(), 1 + MAX_SIZES);
	drop((source, processor));
	assert!(mock.state().terminated(), "the display outlived the processor");
}

/// A size that cannot be built costs none of those kept.
#[test]
fn a_refused_size_evicts_nothing() {
	let (display, mock) = Mock::open(State::default());
	let processor = Processor::with_display(display).expect("the fake processes video");
	let source = nv12_surface(&processor, (64, 64));
	(1..=MAX_SIZES as u32).for_each(|n| drop(processor.resize(&source, (64 * n, 64), None, None).expect("resize")));
	mock.state().fail_contexts = true;
	processor
		.resize(&source, (32, 32), None, None)
		.expect_err("no context, no resize");
	assert_eq!(mock.state().live_contexts(), MAX_SIZES);
}

/// A resize the driver will not take is told from one that broke, so a caller gives up on the
/// format only for the first.
#[test]
fn a_refused_resize_is_told_from_a_failed_one() {
	let process = vec![VAEntrypoint::VAEntrypointVideoProc];
	let (display, mock) = Mock::open(State::default());
	let processor = Processor::with_display(display).expect("the fake processes video");
	let source = nv12_surface(&processor, (64, 64));
	let resize = || processor.resize(&source, (32, 32), None, None);

	mock.state().refuse_pictures = process.clone();
	assert!(matches!(resize(), Err(Error::Refused(_))));
	mock.state().refuse_pictures.clear();

	mock.state().fail_sync = process;
	assert!(matches!(resize(), Err(Error::Failed(_))));
	mock.state().fail_sync.clear();

	let (other, _mock) = Mock::open(State::default());
	let other = Processor::with_display(other).expect("the fake processes video");
	assert!(matches!(
		other.resize(&source, (32, 32), None, None),
		Err(Error::Failed(_))
	));
	drop(resize().expect("the processor outlives both"));
	mock.state().surfaces_left = Some(0);
	assert!(matches!(
		processor.resize(&source, (48, 48), None, None),
		Err(Error::Failed(_))
	));
}

/// An NV12 surface on the fake driver, holding a picture.
fn nv12_surface(processor: &Processor, size: (u32, u32)) -> Surface<()> {
	surface_with(
		processor.display(),
		VA_FOURCC_NV12,
		VA_RT_FORMAT_YUV420,
		size,
		|_, _| {},
	)
}
