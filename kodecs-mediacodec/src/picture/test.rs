use std::num::NonZeroU32;
use std::time::Duration;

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
fn a_keyframe_interval_past_androids_range_is_refused() {
	let check = |interval| check_encoder(&config(640, 480).with_keyframe_interval(interval));
	assert_eq!(check(Duration::ZERO), Ok(30));
	assert_eq!(check(Duration::from_secs(24 * 60 * 60)), Ok(30));
	assert!(check(Duration::from_secs(i32::MAX as u64)).is_err());
	assert!(check(Duration::MAX).is_err());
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
	let packed = Layout::new(Some(4), Some(4), 4, 4).unwrap();
	let mut buffer = [MaybeUninit::new(0); 25];
	assert_eq!(fill_nv12(&mut buffer, frame, 4, 4, packed), Ok(24));
	// SAFETY: the array was created initialized.
	let bytes = buffer.map(|byte| unsafe { byte.assume_init() });
	assert_eq!(
		bytes,
		[
			1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 21, 31, 22, 32, 23, 33, 24, 34, 0
		]
	);
	assert!(fill_nv12(&mut buffer[..23], frame, 4, 4, packed).is_err());
}

#[test]
fn pictures_follow_the_padding_of_the_codec() {
	let frame = I420 {
		y: &[1, 2, 3, 4, 5, 6, 7, 8],
		u: &[21, 22],
		v: &[31, 32],
		stride_y: 4,
		stride_u: 2,
		stride_v: 2,
	};
	let padded = Layout::new(Some(6), Some(3), 4, 2).unwrap();
	let mut buffer = [MaybeUninit::new(0); 24];
	assert_eq!(fill_nv12(&mut buffer, frame, 4, 2, padded), Ok(22));
	// SAFETY: the array was created initialized.
	let bytes = buffer.map(|byte| unsafe { byte.assume_init() });
	assert_eq!(
		bytes,
		[
			1, 2, 3, 4, 4, 4, 5, 6, 7, 8, 8, 8, 5, 6, 7, 8, 8, 8, 21, 31, 22, 32, 0, 0
		]
	);
	assert!(fill_nv12(&mut buffer[..21], frame, 4, 2, padded).is_err());
}

/// Checks every byte against the sample nearest to it, in buffers full of stale bytes.
#[test]
fn padding_repeats_the_edge_and_never_keeps_stale_bytes() {
	const STALE: u8 = 0xaa;
	// Distinct samples, none of them the stale byte.
	let y: Vec<u8> = (0..8 * 6).collect();
	let u: Vec<u8> = (50..50 + 4 * 3).collect();
	let v: Vec<u8> = (70..70 + 4 * 3).collect();
	for (width, height) in [(2, 2), (4, 2), (2, 6), (8, 6)] {
		let frame = I420 {
			y: &y,
			u: &u,
			v: &v,
			stride_y: 8,
			stride_u: 4,
			stride_v: 4,
		};
		for (right, below) in (0..6).flat_map(|right| (0..4).map(move |below| (right, below))) {
			let (stride, rows) = (width + right, height + below);
			let layout = Layout::new(Some(stride as i32), Some(rows as i32), width, height).unwrap();
			let mut buffer = vec![MaybeUninit::new(STALE); stride * rows * 2];
			let size = fill_nv12(&mut buffer, frame, width, height, layout).unwrap();
			assert_eq!(size, stride * (rows + height / 2 - 1) + width);
			for (at, byte) in buffer.iter().enumerate() {
				// SAFETY: the buffer was created initialized.
				let byte = unsafe { byte.assume_init() };
				let (row, column) = (at / stride, at % stride);
				let want = if at >= size {
					STALE
				} else if row < rows {
					y[row.min(height - 1) * 8 + column.min(width - 1)]
				} else {
					let plane = if column % 2 == 0 { &u } else { &v };
					plane[(row - rows) * 4 + (column / 2).min(width / 2 - 1)]
				};
				assert_eq!(
					byte, want,
					"{width}x{height} in {stride}x{rows}: row {row}, column {column}"
				);
			}
		}
	}
}

/// Span NEON's 8- and 16-pair stores, unrolled loops and scalar tails.
/// Each plane stops at the last visible byte, including on the strided path.
#[test]
fn upload_matches_scalar_samples_at_vector_boundaries() {
	for pairs in [7, 8, 9, 15, 16, 17, 31, 32, 33, 65] {
		let width = 2 * pairs;
		for extra in [0, 3] {
			let plane = |columns: usize, rows: usize, padding: usize, seed: usize| {
				let stride = columns + padding;
				let data: Vec<u8> = (0..stride * (rows - 1) + columns)
					.map(|i| (i * 37 + seed) as u8)
					.collect();
				(data, stride)
			};
			let (y, stride_y) = plane(width, 4, extra, 0);
			let (u, stride_u) = plane(pairs, 2, 2 * extra, 71);
			let (v, stride_v) = plane(pairs, 2, 3 * extra, 123);
			let frame = I420 {
				y: &y,
				u: &u,
				v: &v,
				stride_y,
				stride_u,
				stride_v,
			};
			let stride = width + extra;
			let layout = Layout::new(Some(stride as i32), Some(5), width, 4).unwrap();
			let size = 6 * stride + width;
			let mut out = vec![MaybeUninit::uninit(); size];
			assert_eq!(fill_nv12(&mut out, frame, width, 4, layout), Ok(size));
			for (i, byte) in out.iter().enumerate() {
				let (row, x) = (i / stride, i % stride);
				let sample = (x / 2).min(pairs - 1);
				let expected = if row < 5 {
					y[row.min(3) * stride_y + x.min(width - 1)]
				} else if x % 2 == 0 {
					u[(row - 5) * stride_u + sample]
				} else {
					v[(row - 5) * stride_v + sample]
				};
				// SAFETY: fill_nv12 reported the entire buffer initialized, checked under Miri.
				assert_eq!(unsafe { byte.assume_init() }, expected, "width={width}, byte={i}");
			}
		}
	}
}

#[test]
fn an_unknown_or_impossible_layout_is_refused() {
	let layout = |stride, rows| Layout::new(stride, rows, 1920, 1080);
	assert!(layout(Some(1920), Some(1088)).is_ok());
	for (stride, rows) in [
		(None, Some(1088)),
		(Some(1920), None),
		(Some(1919), Some(1088)),
		(Some(1920), Some(0)),
		(Some(-1), Some(1088)),
	] {
		assert!(layout(stride, rows).is_err());
	}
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
	assert!(visible(64, 64, (1, 0, 33, 32)).is_err());
	assert!(visible(64, 64, (0, 1, 32, 33)).is_err());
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
	let overlapping = [Plane { row: 5, ..planes[0] }, planes[1], planes[2]];
	assert!(read_i420(overlapping, window).is_err());
}

/// Nothing is reserved for a picture its planes do not hold.
#[test]
fn an_image_larger_than_its_planes_is_refused() {
	let window = visible(i32::MAX, i32::MAX, (0, 0, 0, 0)).unwrap();
	for row in [0, 1, 1 << 30, usize::MAX] {
		let plane = Plane {
			data: &[0; 16],
			row,
			pixel: 1,
		};
		assert!(read_i420([plane; 3], window).is_err());
	}
}

/// Check the generated pointer-width arithmetic against wide integers without
/// allocating any of the claimed buffers. In particular 65536 squared only
/// fits on the wider target and the final row need not include any padding.
#[test]
fn driver_sizes_match_wide_offsets() {
	for (right, bottom, row, pixel) in [
		(0, 1, 1, 1),
		(1, 0, 1, 1),
		(1, 1, 1, 0),
		(5, 4, 8, 2),
		(5, 4, 9, 2),
		(65536, 65536, 65536, 1),
		(2, 3, i32::MAX as usize, 2),
		(1, 2, usize::MAX, 1),
		(2, 1, usize::MAX, usize::MAX),
		(3, 3, usize::MAX, usize::MAX / 2),
		(2, 1, usize::MAX, usize::MAX - 1),
	] {
		let expected = (|| {
			if right == 0 || bottom == 0 || pixel == 0 {
				return None;
			}
			let last = (right - 1) as u128 * pixel as u128;
			if last >= row as u128 {
				return None;
			}
			usize::try_from((bottom - 1) as u128 * row as u128 + last + 1).ok()
		})();
		for capacity in [0, usize::MAX, expected.unwrap_or(1) - 1, expected.unwrap_or(0)] {
			assert_eq!(
				api::plane_end(right, bottom, row, pixel, capacity),
				expected.filter(|&end| end <= capacity)
			);
		}
	}
	for (w, h, stride, rows) in [
		(2, 2, 3, 3),
		(1920, 1080, 2048, 1088),
		(2, 4, i32::MAX as usize, i32::MAX as usize),
		(65536, 65536, 65536, 65536),
		(2, 2, usize::MAX / 2, 2),
		(2, 4, 2, usize::MAX),
	] {
		let start = rows as u128 * stride as u128;
		let end = (rows as u128 + h as u128 / 2 - 1) * stride as u128 + w as u128;
		assert_eq!(
			api::nv12(w, h, stride, rows),
			usize::try_from(start).ok().zip(usize::try_from(end).ok())
		);
	}
	for dims in [(2, 0, 2, 2), (0, 2, 2, 2), (3, 2, 4, 2), (2, 2, 1, 2), (2, 4, 2, 3)] {
		assert!(api::nv12(dims.0, dims.1, dims.2, dims.3).is_none());
	}
}

#[test]
fn configuration_matches_the_clock_and_android_integer_limits() {
	let max = i64::MAX as u64 / 1000;
	assert!(api::decoder(1, max).is_ok());
	assert!(matches!(api::decoder(1, max + 1), Err(Invalid::Timestamp)));
	assert!(matches!(api::decoder(0, 0), Err(Invalid::Empty)));
	assert_eq!(api::image_time(-1), None);
	assert_eq!(api::image_time(i64::MAX), Some(max));
	for (num, d) in [(1, u32::MAX), (30_000, 1_001), (5, 2), (1_000_000, 1), (u32::MAX, 1)] {
		let rate = FrameRate::new(n(num), n(d));
		for index in [0, 1, u32::MAX as u64, i64::MAX as u64, u64::MAX] {
			let micros = u128::from(index) * u128::from(d) * 1_000_000 / u128::from(num);
			assert_eq!(sample_time(index, rate).ok(), i64::try_from(micros).ok());
		}
		let fps = f64::from(num) / f64::from(d);
		assert_eq!(
			api::encoder(2, 2, num, d, 0, usize::MAX).ok(),
			(fps <= 1_000_000.0).then_some(fps.round().max(1.0) as i32)
		);
	}
	let limit = i32::MAX as u128 * 1_000_000_000;
	assert!(api::encoder(2, 2, 1, 1, limit, usize::MAX).is_ok());
	assert!(matches!(
		api::encoder(2, 2, 1, 1, limit + 1, usize::MAX),
		Err(Invalid::Interval)
	));
	assert_eq!(check_encoder(&config(65536, 65536)).is_ok(), usize::BITS == 64);
}
