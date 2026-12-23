use super::*;
use crate::buffer::Type;
use crate::format::description;
use crate::sys::*;
use crate::{frameinterval, framesize, Device, FourCC};

const YUYV: &[u8; 4] = b"YUYV";

fn end() -> io::Error {
	io::Error::from_raw_os_error(libc::EINVAL)
}

/// A device serves one entry per step, so a caller that stops early leaves the
/// rest unread, and one that reads on past the end issues no more calls.
#[test]
fn reads_one_entry_per_step_until_einval() {
	let mut calls = Vec::new();
	let mut list = entries(|index| {
		calls.push(index);
		if index < 2 {
			Ok(index)
		} else {
			Err(end())
		}
	});
	assert_eq!(list.next().unwrap().unwrap(), 0);
	assert_eq!(list.next().unwrap().unwrap(), 1);
	assert!(list.next().is_none());
	assert!(list.next().is_none());
	drop(list);
	assert_eq!(calls, [0, 1, 2]);
}

#[test]
fn an_error_is_the_last_item() {
	let mut calls = 0;
	let mut list = entries(|index| {
		calls += 1;
		if index == 1 {
			Err(io::Error::from_raw_os_error(libc::ENODEV))
		} else {
			Ok(index)
		}
	});
	assert!(list.next().unwrap().is_ok());
	assert_eq!(list.next().unwrap().unwrap_err().raw_os_error(), Some(libc::ENODEV));
	assert!(list.next().is_none());
	drop(list);
	assert_eq!(calls, 2);
}

/// A list as long as USB descriptors allow is whole; one that never ends fails.
#[test]
fn a_list_that_never_ends_fails_at_the_limit() {
	let full = entries(|index| if index < LIMIT - 1 { Ok(()) } else { Err(end()) });
	assert_eq!(full.collect::<io::Result<Vec<_>>>().unwrap().len(), 255);

	let mut endless = entries(Ok);
	assert_eq!(endless.by_ref().take_while(Result::is_ok).count(), 256);
	assert!(endless.next().is_none());
	let err = entries(Ok).collect::<io::Result<Vec<_>>>().unwrap_err();
	assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn formats_request_the_queue_and_convert_each_entry() {
	let formats: Vec<_> = description::list(Type::VideoCapture, |desc| {
		assert_eq!(desc.type_, Type::VideoCapture as u32);
		let (name, code) = match desc.index {
			0 => (b"YUYV 4:2:2", YUYV),
			1 => (b"MotionJPEG", b"MJPG"),
			_ => return Err(end()),
		};
		desc.description[..name.len()].copy_from_slice(name);
		desc.pixelformat = FourCC::new(code).into();
		desc.flags = desc.index; // V4L2_FMT_FLAG_COMPRESSED on MJPG
		Ok(())
	})
	.map(|format| {
		let format = format.unwrap();
		(format.index, format.description, format.fourcc, format.flags)
	})
	.collect();
	assert_eq!(
		formats,
		[
			(0, "YUYV 4:2:2".into(), FourCC::new(YUYV), description::Flags::empty()),
			(
				1,
				"MotionJPEG".into(),
				FourCC::new(b"MJPG"),
				description::Flags::COMPRESSED
			),
		]
	);
}

#[test]
fn frame_sizes_convert_each_kind_and_end_at_an_unknown_one() {
	let sizes: Vec<_> = framesize::list(FourCC::new(YUYV), |desc| {
		assert_eq!(FourCC::from(desc.pixel_format), FourCC::new(YUYV));
		desc.type_ = desc.index + 1;
		if desc.type_ == v4l2_frmsizetypes_V4L2_FRMSIZE_TYPE_DISCRETE {
			desc.__bindgen_anon_1.discrete = v4l2_frmsize_discrete {
				width: 640,
				height: 480,
			};
		} else {
			desc.__bindgen_anon_1.stepwise = v4l2_frmsize_stepwise {
				min_width: 32,
				max_width: 3840,
				step_width: 2,
				min_height: 16,
				max_height: 2160,
				step_height: 4,
			};
		}
		Ok(())
	})
	.map(|size| size.map(|size| size.to_string()).map_err(|err| err.kind()))
	.collect();
	let range = "Stepwise(32x16 - 3840x2160 with step 2/4)";
	assert_eq!(
		sizes,
		[
			Ok("Discrete(640x480)".to_string()),
			Ok(range.to_string()),
			Ok(range.to_string()),
			Err(io::ErrorKind::InvalidData),
		]
	);
}

#[test]
fn frame_intervals_convert_each_kind_and_end_at_an_unknown_one() {
	let fract = |numerator, denominator| v4l2_fract { numerator, denominator };
	let intervals: Vec<_> = frameinterval::list(FourCC::new(YUYV), 640, 480, |desc| {
		assert_eq!(FourCC::from(desc.pixel_format), FourCC::new(YUYV));
		assert_eq!((desc.width, desc.height), (640, 480));
		desc.type_ = desc.index + 1;
		if desc.type_ == v4l2_frmivaltypes_V4L2_FRMIVAL_TYPE_DISCRETE {
			desc.__bindgen_anon_1.discrete = fract(1001, 30000);
		} else {
			desc.__bindgen_anon_1.stepwise = v4l2_frmival_stepwise {
				min: fract(1, 60),
				max: fract(1, 5),
				step: fract(1, 120),
			};
		}
		Ok(())
	})
	.map(|interval| interval.map(|interval| interval.to_string()).map_err(|err| err.kind()))
	.collect();
	let range = "Stepwise(1/60 - 1/5 with step 1/120)";
	assert_eq!(
		intervals,
		[
			Ok("Discrete(1001/30000)".to_string()),
			Ok(range.to_string()),
			Ok(range.to_string()),
			Err(io::ErrorKind::InvalidData),
		]
	);
}

/// A node that isn't a V4L2 device fails rather than listing nothing.
#[test]
#[cfg_attr(miri, ignore = "issues a real ioctl")]
fn device_listings_propagate_ioctl_errors() {
	fn only_error<T>(mut list: impl Iterator<Item = io::Result<T>>) {
		let err = list.next().expect("an error").map(drop).unwrap_err();
		assert_eq!(err.raw_os_error(), Some(libc::ENOTTY));
		assert!(list.next().is_none());
	}
	let device = Device::with_path("/dev/null").unwrap();
	only_error(device.formats());
	only_error(device.frame_sizes(FourCC::new(YUYV)));
	only_error(device.frame_intervals(FourCC::new(YUYV), 640, 480));
}

mod vivid {
	use super::*;
	use crate::framesize::FrameSizeEnum;

	/// vivid's webcam input lists discrete sizes, each with its intervals.
	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn every_listed_size_has_intervals() {
		let device = crate::io::vivid_node();
		let formats = device.formats().collect::<io::Result<Vec<_>>>().unwrap();
		assert!(!formats.is_empty());
		for format in formats {
			let sizes = device
				.frame_sizes(format.fourcc)
				.collect::<io::Result<Vec<_>>>()
				.unwrap();
			assert!(!sizes.is_empty(), "{} lists no sizes", format.fourcc);
			for size in sizes {
				let FrameSizeEnum::Discrete(size) = size else {
					panic!("expected a discrete size, got {size}");
				};
				let intervals = device
					.frame_intervals(format.fourcc, size.width, size.height)
					.collect::<io::Result<Vec<_>>>()
					.unwrap();
				assert!(!intervals.is_empty(), "{} {size} lists no intervals", format.fourcc);
			}
		}
	}

	#[test]
	#[ignore = "requires the vivid kernel module (`sudo modprobe vivid`)"]
	fn an_unsupported_format_or_size_lists_nothing() {
		let device = crate::io::vivid_node();
		let format = device.formats().next().unwrap().unwrap();
		assert!(device.frame_sizes(FourCC::new(b"\0\0\0\0")).next().is_none());
		assert!(device.frame_intervals(format.fourcc, 1, 1).next().is_none());
	}
}
