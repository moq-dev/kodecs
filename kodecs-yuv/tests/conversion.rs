#![forbid(unsafe_code)]
use kodecs_yuv::*;

fn size(width: usize, height: usize) -> Size {
	Size { width, height }
}
fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

#[test]
fn rejects_invalid_layout_without_writing() {
	let mut output = [9u8; 16];
	let before = output;
	let result = to_rgb(
		size(3, 2),
		Yuv::I420(I420 {
			y: plane(&[0; 6][..], 3),
			cb: plane(&[128; 2][..], 1),
			cr: plane(&[128; 2][..], 1),
		}),
		plane(&mut output, 12),
		Packed::Rgba,
		Color {
			matrix: Matrix::Bt601,
			range: Range::Limited,
		},
	);
	assert_eq!(result, Err(Error::Dimensions));
	assert_eq!(output, before);
}

#[test]
fn i420_nv12_interleave_with_padding() {
	let y = [16, 32, 48, 64, 80, 96, 112, 128];
	let u = [90, 100];
	let v = [140, 150];
	let mut uv = [0; 6];
	i420_to_nv12(
		size(4, 2),
		I420 {
			y: plane(&y[..], 4),
			cb: plane(&u[..], 2),
			cr: plane(&v[..], 2),
		},
		Nv12 {
			y: plane(&mut [0; 8], 4),
			uv: plane(&mut uv, 6),
		},
	)
	.unwrap();
	assert_eq!(&uv[..4], &[90, 140, 100, 150]);
}

#[test]
fn conversion_matches_f64_for_neutral() {
	let mut rgba = [0u8; 16];
	to_rgb(
		size(2, 2),
		Yuv::I420(I420 {
			y: plane(&[128; 4][..], 2),
			cb: plane(&[128][..], 1),
			cr: plane(&[128][..], 1),
		}),
		plane(&mut rgba, 8),
		Packed::Rgba,
		Color {
			matrix: Matrix::Bt709,
			range: Range::Full,
		},
	)
	.unwrap();
	assert_eq!(&rgba[..4], &[128, 128, 128, 255]);
}

#[test]
fn validate_all_planes_before_writing() {
	let color = Color {
		matrix: Matrix::Bt709,
		range: Range::Limited,
	};
	let mut y = [5; 4];
	let mut u = [6];
	let mut v = [7];
	for (s, stride, len, expected) in [
		(size(2, 2), 5, 1, Error::Stride),
		(size(2, 2), usize::MAX, 1, Error::Buffer),
		(size(2, 2), 6, 0, Error::Buffer),
		(size(2, 1), 6, 1, Error::Dimensions),
		(size(0, 2), 6, 1, Error::Dimensions),
	] {
		assert_eq!(
			from_rgb(
				s,
				plane(&[0; 12], stride),
				Packed::Rgb,
				Yuv::I420(I420 {
					y: plane(&mut y, 2),
					cb: plane(&mut u, 1),
					cr: plane(&mut v[..len], 1)
				}),
				color
			),
			Err(expected)
		);
		assert_eq!((y, u, v), ([5; 4], [6], [7]));
	}
}

#[test]
fn scaler_validates_before_writing() {
	let filter = Filter::Bilinear;
	for bad in [
		size(0, 2),
		size(2, 0),
		size((1 << 16) + 2, 2),
		size(2, usize::MAX),
		size(3, 2),
	] {
		assert_eq!(YuvScaler::new(bad, size(2, 2), filter).err(), Some(Error::Dimensions));
		assert_eq!(YuvScaler::new(size(2, 2), bad, filter).err(), Some(Error::Dimensions));
	}
	let mut scaler = YuvScaler::new(size(2, 2), size(2, 2), filter).unwrap();
	let input = Nv12 {
		y: plane(&[16; 4][..], 2),
		uv: plane(&[128; 2][..], 2),
	};
	let (mut y, mut uv) = ([5; 4], [8; 2]);
	scaler
		.scale_nv12(
			input,
			Nv12 {
				y: plane(&mut y, 2),
				uv: plane(&mut uv, 2),
			},
		)
		.unwrap();
	let mut short_scaler = YuvScaler::new(size(2, 2), size(2, 2), filter).unwrap();
	assert_eq!(
		short_scaler.scale_nv12(
			input,
			Nv12 {
				y: plane(&mut y, 2),
				uv: plane(&mut uv[..1], 2)
			}
		),
		Err(Error::Buffer)
	);
	assert_eq!(y, [16, 16, 16, 16]);
	assert_eq!(
		PackedScaler::new(size((1 << 16) + 1, 1), size(2, 2), filter).err(),
		Some(Error::Dimensions)
	);
	let mut packed = PackedScaler::new(size(2, 2), size(2, 2), filter).unwrap();
	assert_eq!(
		packed.scale(plane(&[1; 16], 8), plane(&mut y, 8), Packed::Rgba),
		Err(Error::Buffer)
	);
	let mut odd = PackedScaler::new(size(3, 2), size(1, 1), filter).unwrap();
	let mut pixel = [0; 3];
	odd.scale(plane(&[9; 18], 9), plane(&mut pixel, 3), Packed::Rgb)
		.unwrap();
	assert_eq!(pixel, [9; 3]);
	let mut packed = PackedScaler::new(size(1, 1), size(1, 1), filter).unwrap();
	// A one-row image may have an arbitrary stride. Do not multiply it by the band size.
	let mut pixel = [0; 3];
	packed
		.scale(
			plane(&[4, 17, 36], usize::MAX),
			plane(&mut pixel, usize::MAX),
			Packed::Rgb,
		)
		.unwrap();
	assert_eq!(pixel, [4, 17, 36]);
}

#[test]
fn yuyv_allows_odd_height_and_averages_vertical_pairs() {
	let src = Yuyv {
		plane: plane(&[16, 0, 17, 255, 55, 18, 1, 19, 252][..], 5),
	};
	let mut y = [0; 4];
	let mut u = [0];
	let mut v = [0];
	let mut rgb = [0; 6];
	let color = Color {
		matrix: Matrix::Bt601,
		range: Range::Full,
	};
	to_rgb(size(2, 1), Yuv::Yuyv(src), plane(&mut rgb, 6), Packed::Rgb, color).unwrap();
	assert_eq!(
		to_rgb(size(1, 2), Yuv::Yuyv(src), plane(&mut rgb, 6), Packed::Rgb, color),
		Err(Error::Dimensions)
	);
	yuyv_to_i420(
		size(2, 2),
		src,
		I420 {
			y: plane(&mut y, 2),
			cb: plane(&mut u, 1),
			cr: plane(&mut v, 1),
		},
	)
	.unwrap();
	assert_eq!((y, u, v), ([16, 17, 18, 19], [1], [254]));
}

#[test]
fn repack_matches_scalar() {
	for width in [2, 14, 30, 32, 34, 62, 64, 66, 130] {
		let s = size(width, 4);
		let half = width / 2;
		let byte = |i: usize| (i * 151 + i / 7 * 31) as u8;
		let y: Vec<u8> = (0..4 * width).map(byte).collect();
		let u: Vec<u8> = (0..2 * half).map(|i| byte(i + 1000)).collect();
		let v: Vec<u8> = (0..2 * half).map(|i| byte(i + 3000)).collect();
		let uv: Vec<u8> = u.iter().zip(&v).flat_map(|(&u, &v)| [u, v]).collect();
		let (mut a, mut b, mut c, mut d) = (
			vec![0; 4 * width],
			vec![0; 2 * half],
			vec![0; 2 * half],
			vec![0; 2 * width],
		);
		i420_to_nv12(
			s,
			I420 {
				y: plane(&y, width),
				cb: plane(&u, half),
				cr: plane(&v, half),
			},
			Nv12 {
				y: plane(&mut a, width),
				uv: plane(&mut d, width),
			},
		)
		.unwrap();
		assert_eq!((&a, &d), (&y, &uv));
		a.fill(0);
		nv12_to_i420(
			s,
			Nv12 {
				y: plane(&y, width),
				uv: plane(&uv, width),
			},
			I420 {
				y: plane(&mut a, width),
				cb: plane(&mut b, half),
				cr: plane(&mut c, half),
			},
		)
		.unwrap();
		assert_eq!((&a, &b, &c), (&y, &u, &v));
		let yuyv: Vec<u8> = (0..8 * width).map(byte).collect();
		let luma: Vec<u8> = yuyv.iter().copied().step_by(2).collect();
		let chroma: Vec<u8> = (0..2 * width)
			.map(|i| {
				let at = i / width * 4 * width + i % width * 2 + 1;
				u8::midpoint(yuyv[at], yuyv[at + 2 * width]) + (yuyv[at] ^ yuyv[at + 2 * width]) % 2
			})
			.collect();
		yuyv_to_i420(
			s,
			Yuyv {
				plane: plane(&yuyv, 2 * width),
			},
			I420 {
				y: plane(&mut a, width),
				cb: plane(&mut b, half),
				cr: plane(&mut c, half),
			},
		)
		.unwrap();
		let pairs: Vec<u8> = b.iter().zip(&c).flat_map(|(&u, &v)| [u, v]).collect();
		assert_eq!((&a, &pairs), (&luma, &chroma));
		yuyv_to_nv12(
			s,
			Yuyv {
				plane: plane(&yuyv, 2 * width),
			},
			Nv12 {
				y: plane(&mut a, width),
				uv: plane(&mut d, width),
			},
		)
		.unwrap();
		assert_eq!((&a, &d), (&luma, &chroma));
	}
}

#[test]
fn odd_height_yuyv_leaves_padding_and_accepts_a_short_final_stride() {
	let s = size(2, 3);
	let color = Color {
		matrix: Matrix::Bt709,
		range: Range::Limited,
	};
	let mut yuyv = [7; 14];
	from_rgb(
		s,
		plane(&[0; 22], 8),
		Packed::Rgb,
		Yuv::Yuyv(Yuyv {
			plane: plane(&mut yuyv, 5),
		}),
		color,
	)
	.unwrap();
	assert_eq!(yuyv, [16, 128, 16, 128, 7, 16, 128, 16, 128, 7, 16, 128, 16, 128]);
	let mut rgb = [7; 22];
	to_rgb(
		s,
		Yuv::Yuyv(Yuyv { plane: plane(&yuyv, 5) }),
		plane(&mut rgb, 8),
		Packed::Rgb,
		color,
	)
	.unwrap();
	assert_eq!(rgb, [0, 0, 0, 0, 0, 0, 7, 7, 0, 0, 0, 0, 0, 0, 7, 7, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn i420_clone_rejects_a_short_last_plane_before_luma() {
	let s = size(2, 2);
	let mut scaler = YuvScaler::new(s, s, Filter::Bilinear).unwrap().clone();
	let src = I420 {
		y: plane(&[16, 32, 48, 64][..], 2),
		cb: plane(&[90], usize::MAX),
		cr: plane(&[140], 1),
	};
	let (mut y, mut u, mut v) = ([7; 5], [8], [9]);
	for len in [0, 1] {
		let dst = I420 {
			y: plane(&mut y[..], 3),
			cb: plane(&mut u, 1),
			cr: plane(&mut v[..len], usize::MAX),
		};
		let result = scaler.scale_i420(src, dst);
		if len == 0 {
			assert_eq!(result, Err(Error::Buffer));
			assert_eq!((y, u, v), ([7; 5], [8], [9]));
		} else {
			result.unwrap();
			assert_eq!((y, u, v), ([16, 32, 7, 48, 64], [90], [140]));
		}
	}
}

mod reference;

/// Short enough for both Miri target widths. Vary the row while the
/// unchanged height has to stay sharp, even with the Mitchell kernel.
#[test]
fn single_axis_filters() {
	const INPUT: [u8; 9] = [0, 0, 255, 0, 0, 128, 96, 224, 64];
	let src: Vec<_> = INPUT.into_iter().flat_map(|x| [x, 255 - x, 80]).collect();
	for filter in reference::FILTERS {
		for width in [1, 3, 9, 13] {
			let mut dst = vec![0; width * 3];
			PackedScaler::new(size(INPUT.len(), 1), size(width, 1), filter)
				.unwrap()
				.scale(plane(&src, src.len()), plane(&mut dst, width * 3), Packed::Rgb)
				.unwrap();
			if width == INPUT.len() {
				assert_eq!(dst, src);
				continue;
			}
			let ratio = INPUT.len() as f64 / width as f64;
			for (x, rgb) in dst.as_chunks::<3>().0.iter().enumerate() {
				let center = (x as f64 + 0.5) * ratio;
				let mut total = 0.;
				let mut sum = 0.;
				for (at, value) in INPUT.into_iter().enumerate() {
					let weight = reference::kernel(filter, (at as f64 + 0.5 - center).abs() / ratio.max(1.));
					total += weight;
					sum += weight * f64::from(value);
				}
				let red = (sum / total).round().clamp(0., 255.) as u8;
				assert!(rgb[0].abs_diff(red) <= 1 && rgb[1].abs_diff(255 - red) <= 1);
				assert_eq!(rgb[2], 80);
			}
		}
	}
}
