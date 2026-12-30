use std::num::NonZeroU32;

use super::*;
use crate::Codec;

fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

fn config(width: u32, height: u32) -> Config {
	Config::new(
		Codec::H264,
		n(width),
		n(height),
		FrameRate::new(n(30), n(1)),
		n(1_000_000),
	)
}

#[test]
fn encoder_configuration_is_checked_up_front() {
	assert!(check_encoder(&config(1280, 720)).is_ok());
	assert!(check_encoder(&config(1079, 1920)).is_err());
	assert!(check_encoder(&config(1080, 1921)).is_err());
	let mut fast = config(16, 16);
	fast.framerate = FrameRate::new(n(1_000_001), n(1));
	assert!(check_encoder(&fast).is_err());
	assert_eq!(dimensions(&config(1280, 720)), Ok((1280, 720)));
	assert!(dimensions(&config(1 << 31, 720)).is_err());
	assert!(bitrate(n(u32::MAX)).is_err());
}

#[test]
fn decoder_input_fits_a_full_hd_stream_whatever_was_configured() {
	// Half of a raw 1920x1088 picture.
	const FULL_HD: i32 = 1920 * 1088 * 3 / 2 / 2;
	assert_eq!(max_access_unit(&config(640, 360)), Ok(FULL_HD));
	assert_eq!(max_access_unit(&config(1080, 1920)), Ok(FULL_HD));
	assert_eq!(max_access_unit(&config(3840, 2160)), Ok(3840 * 2160 * 3 / 2 / 2));
	assert!(max_access_unit(&config(u32::MAX, u32::MAX)).is_err());
}

#[test]
fn only_named_color_pairs_are_accepted() {
	let color = |primaries, matrix| Color {
		primaries,
		matrix,
		..Color::default()
	};
	assert_eq!(color_standard(Color::default()), Ok(1));
	assert_eq!(color_standard(color(Primaries::Bt470bg, Matrix::Bt601)), Ok(2));
	assert_eq!(color_standard(color(Primaries::Smpte170m, Matrix::Bt601)), Ok(4));
	assert_eq!(color_standard(color(Primaries::Bt2020, Matrix::Bt2020)), Ok(6));
	assert!(color_standard(color(Primaries::Bt709, Matrix::Bt601)).is_err());
}

#[test]
fn the_codec_clock_advances_without_drift_or_overflow() {
	let ntsc = FrameRate::new(n(30_000), n(1_001));
	assert_eq!(sample_time(0, ntsc), Ok(0));
	assert_eq!(sample_time(1, ntsc), Ok(33_366));
	assert_eq!(sample_time(30_000, ntsc), Ok(1_001_000_000));
	assert!(sample_time(u64::MAX, FrameRate::new(n(1), n(u32::MAX))).is_err());
}

/// Every plane has its own stride, garbage padding, and an unpadded last row.
#[test]
fn padded_planes_become_packed_nv12() {
	const X: u8 = 0xee;
	let frame = I420 {
		y: &[1, 2, 3, 4, X, X, 5, 6, 7, 8, X, X, 9, 10, 11, 12, X, X, 13, 14, 15, 16],
		u: &[21, 22, X, 23, 24],
		v: &[31, 32, X, X, 33, 34],
		stride_y: 6,
		stride_u: 3,
		stride_v: 4,
	};
	let mut buffer = [MaybeUninit::new(0); 25];
	assert_eq!(fill_nv12(&mut buffer, frame, 4, 4), Ok(24));
	// SAFETY: the array was created initialized.
	let bytes = buffer.map(|byte| unsafe { byte.assume_init() });
	assert_eq!(
		bytes,
		[
			1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 21, 31, 22, 32, 23, 33, 24, 34, 0
		]
	);
	assert!(fill_nv12(&mut buffer[..23], frame, 4, 4).is_err());
}

#[test]
fn the_crop_selects_the_visible_picture() {
	let window = |left, top, width, height| Window {
		left,
		top,
		width,
		height,
	};
	assert_eq!(visible(1920, 1088, (0, 0, 1920, 1080)), Ok(window(0, 0, 1920, 1080)));
	assert_eq!(visible(1920, 1088, (0, 0, 0, 0)), Ok(window(0, 0, 1920, 1088)));
	assert_eq!(visible(64, 64, (2, 4, 33, 35)), Ok(window(2, 4, 30, 30)));
	assert!(visible(64, 64, (0, 0, 65, 64)).is_err());
	assert!(visible(64, 64, (-2, 0, 64, 64)).is_err());
	assert!(visible(64, 64, (4, 4, 5, 64)).is_err());
	assert!(visible(0, 0, (0, 0, 0, 0)).is_err());
}

/// A 4x4 picture at (2, 2) of a padded 6x6 image with NV12 chroma, whose U and V
/// views overlap and stop at their last sample.
#[test]
fn interleaved_chroma_is_read_through_the_crop() {
	let luma: Vec<u8> = (0..8 * 5 + 6).collect();
	let chroma: Vec<u8> = (100..100 + 8 * 2 + 6).collect();
	let plane = |data, pixel| Plane { data, row: 8, pixel };
	let u = &chroma[..chroma.len() - 1];
	let planes = [plane(&luma[..], 1), plane(u, 2), plane(&chroma[1..], 2)];
	let window = Window {
		left: 2,
		top: 2,
		width: 4,
		height: 4,
	};
	assert_eq!(
		read_i420(planes, window).unwrap(),
		[
			18, 19, 20, 21, 26, 27, 28, 29, 34, 35, 36, 37, 42, 43, 44, 45, // Y
			110, 112, 118, 120, // U
			111, 113, 119, 121, // V
		]
	);

	let short = [planes[0], plane(&u[..u.len() - 1], 2), planes[2]];
	assert!(read_i420(short, window).is_err());
	let flat = [planes[0], plane(u, 0), planes[2]];
	assert!(read_i420(flat, window).is_err());
}
