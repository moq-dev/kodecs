use super::*;
use crate::mock::{Call, Mock, State};
use crate::testing::{blank_surface, inode, surface_with};
use crate::{
	VA_FOURCC_BGRX, VA_FOURCC_NV12, VA_FOURCC_P010, VA_RT_FORMAT_RGB32, VA_RT_FORMAT_YUV420, VA_RT_FORMAT_YUV420_10,
};

#[test]
fn explicit_pipeline_describes_rgb_and_420_siting() {
	let (display, _mock) = Mock::open(State::default());
	let rgb = blank_surface(&display, VA_FOURCC_BGRX, VA_RT_FORMAT_RGB32, (64, 64));
	let mut params = pipeline(&rgb, VA_RT_FORMAT_YUV420, Colors::Explicit, None, Some(Color::BT709));
	let inner = params.inner_mut();
	assert_eq!(
		inner.surface_color_standard as u8,
		bindings::_VAProcColorStandardType_VAProcColorStandardExplicit as u8
	);
	assert_eq!(
		inner.input_color_properties.color_range,
		bindings::VA_SOURCE_RANGE_FULL as u8
	);
	assert_eq!(inner.input_color_properties.matrix_coefficients, 0);
	assert_eq!(inner.output_color_properties.chroma_sample_location, 6);

	let yuv = blank_surface(&display, VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, (64, 64));
	let mut untagged = pipeline(&yuv, VA_RT_FORMAT_YUV420, Colors::Explicit, None, None);
	let inner = untagged.inner_mut();
	assert_eq!(inner.surface_color_standard as u8, 0);
	assert_eq!(inner.input_color_properties.chroma_sample_location, 0);
}

#[test]
fn untagged_p010_can_be_retiled_but_not_reduced_to_nv12() {
	let (display, _mock) = Mock::open(State::default());
	let processor = Processor::with_display(display).expect("the fake processes video");
	let p010 = || blank_surface(processor.display(), VA_FOURCC_P010, VA_RT_FORMAT_YUV420_10, (64, 64));
	let input = p010();
	assert!(matches!(
		processor.resize(&input, input.size(), None, Some(Color::BT709)),
		Err(Error::Refused(_))
	));
	processor.blit(&input, &p010(), None, None).expect("re-tile P010");
}

#[test]
#[ignore = "requires a VA-API GPU driver"]
fn rgb_black_and_white_map_to_limited_luma() {
	let processor = Processor::with_display(crate::testing::display()).expect("open VPP");
	let input = surface_with(
		processor.display(),
		VA_FOURCC_BGRX,
		VA_RT_FORMAT_RGB32,
		(640, 480),
		|data, image| {
			for y in 0..480 {
				let row = image.offsets[0] as usize + y * image.pitches[0] as usize;
				data[row..row + 320 * 4].fill(0);
				data[row + 320 * 4..row + 640 * 4].fill(255);
			}
		},
	);
	let output = processor
		.resize(&input, input.size(), None, Some(Color::BT709))
		.expect("convert RGB");
	let [black, white] = halves(&output);
	assert!(
		black.abs_diff(16) <= 1 && white.abs_diff(235) <= 1,
		"black {black}, white {white}"
	);
}

#[test]
#[ignore = "requires a VA-API GPU driver"]
fn cropped_prime_excludes_padding_from_luma_and_chroma() {
	let processor = Processor::with_display(crate::testing::display()).expect("open VPP");
	let visible = (1920, 1080);
	for (fourcc, format, bytes, color) in [
		(VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, 1, None),
		(VA_FOURCC_P010, VA_RT_FORMAT_YUV420_10, 2, Some(Color::BT709)),
	] {
		let source = |height| {
			surface_with(
				processor.display(),
				fourcc,
				format,
				(visible.0, height),
				|data, image| {
					for (plane, value) in [(0, 40), (1, 128)] {
						for y in 0..(height as usize >> plane) {
							let row = image.offsets[plane] as usize + y * image.pitches[plane] as usize;
							let sample = if y < (visible.1 as usize >> plane) { value } else { 235 };
							// P010 stores the ten bits at the high end of a little-endian word.
							for pixel in data[row..row + visible.0 as usize * bytes].chunks_exact_mut(bytes) {
								pixel.copy_from_slice(&[0, sample][2 - bytes..]);
							}
						}
					}
				},
			)
		};
		let exact = source(visible.1);
		let padded = source(1088);
		let exported = padded.export_prime().expect("export the padded surface");
		let buffer = DmaBuf::from_prime_cropped(exported, visible.0, visible.1).expect("crop the export");
		let cropped = processor.import(buffer).expect("import visible rows");
		let expected = processor
			.resize(&exact, visible, color, color)
			.expect("convert exact size");
		let actual = processor
			.resize(&cropped, visible, color, color)
			.expect("convert visible picture");
		let expected = expected.download().expect("read exact size").data;
		let actual = actual.download().expect("read cropped surface").data;
		assert_eq!(actual.len(), expected.len());
		let differences = actual.iter().zip(&expected).filter(|(a, b)| a != b).count();
		assert_eq!(differences, 0, "padding leaked for {fourcc:#x}");
	}
}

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
