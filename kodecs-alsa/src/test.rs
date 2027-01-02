use super::*;

#[test]
fn unwind_safe() {
	fn check<T: std::panic::RefUnwindSafe>() {}
	check::<Playback<i16>>();
	check::<Capture<f32>>();
	check::<pcm::Timestamp>();
	check::<Error>();
	check::<Card>();
	check::<Ctl>();
	check::<device_name::Hint>();
}

#[test]
fn card_names() {
	for power in 0..=9 {
		let limit = 10i32.pow(power);
		for index in [
			limit - 1,
			limit,
			limit + 1,
			-limit + 1,
			-limit,
			-limit - 1,
			i32::MIN,
			i32::MAX,
		] {
			let (name, start) = api::card_name(index);
			assert_eq!(&name[start..], format!("hw:{index}\0").as_bytes());
		}
	}
}

#[test]
fn device_hints() {
	for expected in [b"Input".as_slice(), b"Output"] {
		let mut value = [0u8; 7];
		value[..expected.len()].copy_from_slice(expected);
		for n in 0..=value.len() {
			assert_eq!(
				api::ioid(&value[..n]),
				(n == expected.len()).then_some(expected == b"Input")
			);
		}
		for at in 0..expected.len() {
			for byte in 0..=255 {
				if cfg!(miri) && ![0, 255, expected[at]].contains(&byte) {
					continue;
				}
				value[at] = byte;
				let hint = &value[..expected.len()];
				let oracle = match std::str::from_utf8(hint).ok() {
					Some("Input") => Some(true),
					Some("Output") => Some(false),
					_ => None,
				};
				assert_eq!(api::ioid(hint), oracle);
			}
			value[at] = expected[at];
		}
	}
}
