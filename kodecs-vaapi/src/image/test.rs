use super::*;

#[test]
fn images_can_cross_threads() {
	fn assert_send_sync<T: Send + Sync>() {}
	assert_send_sync::<Image<'static>>();
	assert_send_sync::<ImageMut<'static>>();
}

#[test]
fn mapping_checks_the_reported_slice_length() {
	use crate::mock::{Mock, State};

	let (display, mock) = Mock::open(State::default());
	let format = display.query_image_formats().unwrap()[0];
	let mut created = create(&display, format, (16, 16)).unwrap();
	// Exercise the driver's length field without ever constructing a slice over the mock's
	// smaller allocation. Every u32 fits on 64-bit targets, only half do on 32-bit targets.
	created.image.data_size = u32::MAX;
	let mapping = Mapping::new(created, (16, 16));
	assert_eq!(mapping.is_ok(), cfg!(target_pointer_width = "64"));
	drop(mapping);
	drop(display);
	assert!(mock.state().terminated());
}
