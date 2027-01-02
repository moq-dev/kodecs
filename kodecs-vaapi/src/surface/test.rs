use crate::mock::{Call, Mock, State};
use crate::{VA_FOURCC_NV12, VA_RT_FORMAT_YUV420};

#[test]
fn a_failed_surface_destroys_those_made_before_it() {
	let (display, mock) = Mock::open(State {
		surfaces_left: Some(1),
		..Default::default()
	});
	mock.take_calls();
	let made = display.create_surfaces(
		VA_RT_FORMAT_YUV420,
		Some(VA_FOURCC_NV12),
		64,
		64,
		None,
		vec![(), (), ()],
	);
	assert!(made.is_err());
	let calls = mock.take_calls();
	let [Call::CreateSurface(id), Call::DestroySurface(destroyed)] = calls[..] else {
		panic!("the one surface made must be destroyed: {calls:?}");
	};
	assert_eq!(id, destroyed);
}

#[test]
fn a_surface_keeps_its_display_alive() {
	let (display, mock) = Mock::open(State::default());
	let surface = display
		.create_surface(VA_RT_FORMAT_YUV420, Some(VA_FOURCC_NV12), 64, 64, None, ())
		.expect("create a surface");
	let id = surface.id();
	drop(display);
	drop(surface);
	assert_eq!(
		mock.take_calls(),
		[
			Call::Initialize,
			Call::CreateSurface(id),
			Call::DestroySurface(id),
			Call::Terminate
		]
	);
}

/// The driver reads an imported buffer's descriptor through the attribute pointing at it, which
/// the mock accepts only alongside the DRM PRIME 2 memory type.
#[test]
fn an_imported_dmabuf_hands_the_driver_its_descriptor() {
	use std::os::fd::{AsRawFd, OwnedFd};

	use crate::dmabuf::{DmaBuf, Plane, drm};

	let (display, mock) = Mock::open(State::default());
	let fd = OwnedFd::from(std::fs::File::open("/dev/null").expect("open /dev/null"));
	let raw = fd.as_raw_fd();
	let buffer = DmaBuf {
		drm_format: drm::NV12,
		modifier: 0,
		width: 64,
		height: 48,
		planes: vec![
			Plane { offset: 0, pitch: 64 },
			Plane {
				offset: 64 * 48,
				pitch: 64,
			},
		],
		fd,
		color: None,
	};
	let surface = buffer.import(&display, None).expect("import the buffer");

	let state = mock.state();
	let [imported] = &state.imports[..] else {
		panic!("one descriptor read: {:?}", state.imports);
	};
	assert_eq!(
		(imported.fourcc, imported.width, imported.height),
		(VA_FOURCC_NV12, 64, 48)
	);
	assert_eq!(imported.objects[0].fd, raw);
	assert_eq!(imported.layers[0].num_planes, 2);
	assert_eq!(imported.layers[0].offset[1], 64 * 48);
	drop(state);
	drop(surface);
}

#[test]
fn a_cropped_prime_import_keeps_the_coded_plane_layout() {
	use crate::dmabuf::DmaBuf;

	let (display, mock) = Mock::open(State::default());
	let source = crate::testing::surface_with(&display, VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, (64, 48), |_, _| {});
	let descriptor = || source.export_prime().expect("export NV12");
	for (width, height) in [(0, 48), (64, 0), (65, 48), (64, 49)] {
		let mut exported = descriptor();
		exported.width = width;
		exported.height = height;
		assert!(DmaBuf::from_prime(exported).is_err());
	}
	for (width, height) in [(0, 48), (64, 0), (65, 48), (64, 49)] {
		assert!(DmaBuf::from_prime_cropped(descriptor(), width, height).is_err());
	}

	let cropped = DmaBuf::from_prime_cropped(descriptor(), 64, 40).expect("valid crop");
	let surface = cropped.import(&display, None).expect("import the visible rows");
	assert_eq!(surface.size(), (64, 40));
	let state = mock.state();
	let [imported] = &state.imports[..] else {
		panic!("expected one import");
	};
	assert_eq!((imported.width, imported.height), (64, 40));
	assert_eq!(imported.layers[0].offset[1], 64 * 48);
	assert_eq!(&imported.layers[0].pitch[..2], &[64, 64]);
}
