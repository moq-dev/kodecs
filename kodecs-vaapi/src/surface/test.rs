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
	let mut surfaces = display
		.create_surfaces(VA_RT_FORMAT_YUV420, Some(VA_FOURCC_NV12), 64, 64, None, vec![()])
		.expect("create a surface");
	let surface = surfaces.pop().expect("one surface");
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
