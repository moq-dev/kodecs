use super::super::Plane;
use super::*;
use crate::FourCC;

/// A format as a driver reports it: each plane's stride and size.
fn format(fourcc: &[u8; 4], width: u32, height: u32, planes: &[(u32, u32)]) -> Format {
	Format {
		fourcc: FourCC::new(fourcc),
		width,
		height,
		color: Default::default(),
		field: Default::default(),
		planes: planes.iter().map(|&(stride, size)| Plane { stride, size }).collect(),
	}
}

fn at(plane: usize, offset: usize, stride: usize) -> Component {
	Component { plane, offset, stride }
}

/// Chroma follows every row of the format, not the picture's, and not the bytes a
/// driver adds to the end of the plane: `venus` adds 12 KiB, then fills the page.
#[test]
fn chroma_follows_the_padded_rows() {
	for size in [1920 * 1088 * 3 / 2, 3_145_728] {
		let nv12 = format(b"NV12", 1920, 1088, &[(1920, size)]);
		let layout = Layout::new(&nv12, Rect::new(1920, 1080)).unwrap();
		assert_eq!(layout.y, at(0, 0, 1920));
		assert_eq!(layout.u, at(0, 1920 * 1088, 1920));
		assert_eq!(layout.v, None);

		let yu12 = format(b"YU12", 1920, 1088, &[(1920, size)]);
		let layout = Layout::new(&yu12, Rect::new(1920, 1080)).unwrap();
		assert_eq!(layout.u, at(0, 1920 * 1088, 960));
		assert_eq!(layout.v, Some(at(0, 1920 * 1088 + 960 * 544, 960)));
	}
}

#[test]
fn planar_chroma_follows_the_padded_stride() {
	let yu12 = format(b"YU12", 360, 240, &[(384, 384 * 240 * 3 / 2)]);
	let layout = Layout::new(&yu12, Rect::new(360, 240)).unwrap();
	assert_eq!(layout.y, at(0, 0, 384));
	assert_eq!(layout.u, at(0, 384 * 240, 192));
	assert_eq!(layout.v, Some(at(0, 384 * 240 + 192 * 120, 192)));

	let odd = format(b"YU12", 3, 2, &[(3, 3 * 2 + 2 * 2)]);
	let layout = Layout::new(&odd, Rect::new(3, 2)).unwrap();
	assert_eq!(layout.y, at(0, 0, 3));
	assert_eq!(layout.u, at(0, 6, 2));
	assert_eq!(layout.v, Some(at(0, 8, 2)));
}

/// A driver that pads no row may report no stride.
#[test]
fn a_missing_stride_is_the_width() {
	let nv12 = format(b"NV12", 64, 48, &[(0, 64 * 48 * 3 / 2)]);
	let layout = Layout::new(&nv12, Rect::new(64, 48)).unwrap();
	assert_eq!(layout.y, at(0, 0, 64));
	assert_eq!(layout.u, at(0, 64 * 48, 64));
}

#[test]
fn an_odd_nm12_width_rounds_up_the_uv_stride() {
	let nm12 = format(b"NM12", 17, 2, &[(17, 17 * 2), (0, 0)]);
	let layout = Layout::new(&nm12, Rect::new(17, 2)).unwrap();
	assert_eq!(layout.u, at(1, 0, 18));
}

#[test]
fn a_contiguous_nv12_stride_must_be_even() {
	for (width, stride) in [(17, 0), (17, 17), (16, 17)] {
		let nv12 = format(b"NV12", width, 2, &[(stride, 18 * 3)]);
		let err = Layout::new(&nv12, Rect::new(width, 2)).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidData, "width {width}, stride {stride}");
	}

	let nv12 = format(b"NV12", 17, 2, &[(18, 18 * 3)]);
	let layout = Layout::new(&nv12, Rect::new(17, 2)).unwrap();
	assert_eq!(layout.y, at(0, 0, 18));
	assert_eq!(layout.u, at(0, 18 * 2, 18));
}

/// The crop moves each component, chroma half as far in each direction.
#[test]
fn a_crop_moves_every_component() {
	let visible = Rect {
		left: 16,
		top: 8,
		width: 1888,
		height: 1072,
	};
	let size = 1920 * 1088 * 3 / 2;
	let layout = Layout::new(&format(b"NV12", 1920, 1088, &[(1920, size)]), visible).unwrap();
	assert_eq!(layout.y.offset, 8 * 1920 + 16);
	assert_eq!(layout.u.offset, 1920 * 1088 + 4 * 1920 + 16);

	let layout = Layout::new(&format(b"YU12", 1920, 1088, &[(1920, size)]), visible).unwrap();
	assert_eq!(layout.u.offset, 1920 * 1088 + 4 * 960 + 8);
	assert_eq!(layout.v.unwrap().offset, 1920 * 1088 + 960 * 544 + 4 * 960 + 8);

	let planes = [(1920, 1920 * 1088), (1920, 1920 * 544)];
	let layout = Layout::new(&format(b"NM12", 1920, 1088, &planes), visible).unwrap();
	assert_eq!(layout.u, at(1, 4 * 1920 + 16, 1920));

	let planes = [(1920, 1920 * 1088), (960, 960 * 544), (1024, 1024 * 544)];
	let layout = Layout::new(&format(b"YM12", 1920, 1088, &planes), visible).unwrap();
	assert_eq!(layout.u, at(1, 4 * 960 + 8, 960));
	assert_eq!(layout.v, Some(at(2, 4 * 1024 + 8, 1024)));
}

#[test]
fn a_rectangle_outside_the_picture_is_refused() {
	let format = format(b"NV12", 320, 240, &[(320, 320 * 240 * 3 / 2)]);
	for visible in [
		Rect::new(321, 240),
		Rect::new(320, 241),
		Rect {
			left: 1,
			..Rect::new(320, 240)
		},
		Rect {
			top: u32::MAX,
			..Rect::new(320, 240)
		},
	] {
		let err = Layout::new(&format, visible).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{visible:?}");
	}
}

#[test]
fn odd_420_crop_origins_are_refused() {
	let format = format(b"NV12", 320, 240, &[(320, 320 * 240 * 3 / 2)]);
	for visible in [
		Rect {
			left: 1,
			..Rect::new(318, 240)
		},
		Rect {
			top: 1,
			..Rect::new(320, 238)
		},
	] {
		let err = Layout::new(&format, visible).unwrap_err();
		assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{visible:?}");
	}
}

#[test]
fn an_unknown_format_is_refused() {
	let visible = Rect::new(320, 240);
	let rgb = Layout::new(&format(b"RGB3", 320, 240, &[(960, 960 * 240)]), visible);
	assert_eq!(rgb.unwrap_err().kind(), io::ErrorKind::Unsupported);
	let split = Layout::new(
		&format(b"YM12", 320, 240, &[(320, 320 * 240), (320, 320 * 120)]),
		visible,
	);
	assert_eq!(split.unwrap_err().kind(), io::ErrorKind::InvalidData);
}

/// No numbers a driver can report may overflow.
#[test]
fn extreme_numbers_never_overflow() {
	const MAX: u32 = u32::MAX;
	let edge = Rect {
		left: MAX - 1,
		top: MAX - 1,
		width: 1,
		height: 1,
	};
	for (fourcc, planes) in [(b"NV12", 1), (b"YU12", 1), (b"NM12", 2), (b"YM12", 3)] {
		for (stride, size) in [(MAX, MAX), (0, MAX), (1, MAX)] {
			let planes = vec![(stride, size); planes];
			// An offset past the address space fails; it must not wrap.
			if let Ok(layout) = Layout::new(&format(fourcc, MAX, MAX, &planes), edge) {
				assert!(layout.y.offset as u128 >= u128::from(MAX - 1) * u128::from(MAX));
			}
		}
	}
}
