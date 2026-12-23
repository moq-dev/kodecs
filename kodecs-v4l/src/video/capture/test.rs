mod vivid {
	use crate::video::Capture;
	use crate::Format;

	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn capture_negotiates_an_enumerated_format() {
		let device = crate::io::vivid_node();
		let first = device.formats().next().expect("vivid lists formats").unwrap();
		let requested = Format::new(63, 47, first.fourcc);
		let actual = device.set_format(&requested).unwrap();
		let active = device.format().unwrap();
		assert_eq!(actual.fourcc, requested.fourcc);
		assert_eq!(
			(actual.width, actual.height, actual.fourcc, actual.stride, actual.size),
			(active.width, active.height, active.fourcc, active.stride, active.size)
		);
	}
}
