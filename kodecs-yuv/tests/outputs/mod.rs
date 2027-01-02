//! What every kernel writes for one picture, which the unit tests compare between instruction sets
//! and `examples/parity.rs` between native Rust and WebAssembly.

use super::*;

fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

/// Every kernel's output for one picture whose sides leave a rest in each vector block.
pub fn outputs(filters: &[Filter]) -> Vec<Vec<u8>> {
	let size = Size { width: 150, height: 38 };
	let bytes: Vec<u8> = (0..150u32 * 38 * 4)
		.map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
		.collect();
	let mut all = Vec::new();
	for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
		for range in [Range::Limited, Range::Full] {
			let color = Color { matrix, range };
			for (layout, channels) in [(Packed::Rgb, 3), (Packed::Rgba, 4), (Packed::Bgra, 4)] {
				let packed = plane(&bytes[..], 150 * channels);
				let (mut y, mut u, mut v) = (vec![0; 150 * 38], vec![0; 75 * 19], vec![0; 75 * 19]);
				let planes = Yuv::I420(I420 {
					y: plane(&mut y[..], 150),
					cb: plane(&mut u, 75),
					cr: plane(&mut v, 75),
				});
				from_rgb(size, packed, layout, planes, color).unwrap();
				let (mut luma, mut uv, mut yuyv) = (vec![0; 150 * 38], vec![0; 150 * 19], vec![0; 300 * 38]);
				let nv12 = Yuv::Nv12(Nv12 {
					y: plane(&mut luma[..], 150),
					uv: plane(&mut uv, 150),
				});
				from_rgb(size, packed, layout, nv12, color).unwrap();
				from_rgb(
					size,
					packed,
					layout,
					Yuv::Yuyv(Yuyv {
						plane: plane(&mut yuyv[..], 300),
					}),
					color,
				)
				.unwrap();
				for src in [
					Yuv::I420(I420 {
						y: plane(&bytes[..], 150),
						cb: plane(&bytes, 75),
						cr: plane(&bytes[99..], 75),
					}),
					Yuv::Nv12(Nv12 {
						y: plane(&bytes, 150),
						uv: plane(&bytes, 150),
					}),
					Yuv::Yuyv(Yuyv {
						plane: plane(&bytes, 300),
					}),
				] {
					let mut rgb = vec![0; 150 * 38 * channels];
					to_rgb(size, src, plane(&mut rgb, 150 * channels), layout, color).unwrap();
					all.push(rgb);
				}
				all.extend([y, u, v, luma, uv, yuyv]);
			}
		}
	}
	let (mut y, mut uv) = (vec![0; 150 * 38], vec![0; 150 * 19]);
	yuyv_to_nv12(
		size,
		Yuyv {
			plane: plane(&bytes, 300),
		},
		Nv12 {
			y: plane(&mut y, 150),
			uv: plane(&mut uv, 150),
		},
	)
	.unwrap();
	all.extend([y, uv]);
	let (mut y, mut u, mut v, mut uv) = (vec![0; 150 * 38], vec![0; 75 * 19], vec![0; 75 * 19], vec![0; 150 * 19]);
	let from = Nv12 {
		y: plane(&bytes[..], 150),
		uv: plane(&bytes, 150),
	};
	let to = I420 {
		y: plane(&mut y[..], 150),
		cb: plane(&mut u, 75),
		cr: plane(&mut v, 75),
	};
	nv12_to_i420(size, from, to).unwrap();
	let from = I420 {
		y: plane(&y[..], 150),
		cb: plane(&v, 75),
		cr: plane(&u, 75),
	};
	let mut luma = vec![0; 150 * 38];
	let to = Nv12 {
		y: plane(&mut luma[..], 150),
		uv: plane(&mut uv, 150),
	};
	i420_to_nv12(size, from, to).unwrap();
	all.extend([y, u, v, luma, uv]);
	for &filter in filters {
		for output in [Size { width: 46, height: 12 }, Size { width: 198, height: 62 }] {
			let (width, height) = (output.width, output.height);
			let (mut y, mut uv) = (vec![0; width * height], vec![0; width * height / 2]);
			let from = Nv12 {
				y: plane(&bytes[..], 150),
				uv: plane(&bytes, 150),
			};
			let to = Nv12 {
				y: plane(&mut y[..], width),
				uv: plane(&mut uv, width),
			};
			YuvScaler::new(size, output, filter)
				.unwrap()
				.scale_nv12(from, to)
				.unwrap();
			all.extend([y, uv]);
		}
		for output in [Size { width: 47, height: 11 }, Size { width: 199, height: 61 }] {
			let mut dst = vec![0; output.width * output.height * 4];
			let to = plane(&mut dst[..], output.width * 4);
			let mut scaler = PackedScaler::new(size, output, filter).unwrap();
			scaler.scale(plane(&bytes, 600), to, Packed::Rgba).unwrap();
			all.push(dst);
		}
		// Q26 line kernels, first across a wide row, then down a tall column.
		for (input, output) in [
			(Size { width: 1536, height: 3 }, Size { width: 1, height: 63 }),
			(Size { width: 3, height: 1536 }, Size { width: 63, height: 1 }),
		] {
			let mut dst = vec![0; output.width * output.height * 4];
			PackedScaler::new(input, output, filter)
				.unwrap()
				.scale(
					plane(&bytes, input.width * 4),
					plane(&mut dst, output.width * 4),
					Packed::Rgba,
				)
				.unwrap();
			all.push(dst);
		}
	}
	all
}

/// Additional outputs exercising WideBands (Q14/Q18/Q22 vertical + Q26 horizontal),
/// HorizontalBands (direct and rolling Q6 ring), and YUYV-to-I420 repack across all
/// instruction sets and WebAssembly targets without altering the legacy `outputs` digest.
pub fn extended_outputs(filters: &[Filter]) -> Vec<Vec<u8>> {
	let bytes: Vec<u8> = (0..320usize * 320)
		.map(|i| ((i as u32).wrapping_mul(2_654_435_761) >> 24) as u8)
		.collect();
	let mut all = Vec::new();
	// YUYV -> I420 repack (with non-multiple-of-32 width).
	let size = Size { width: 150, height: 38 };
	let (mut y, mut u, mut v) = (vec![0; 150 * 38], vec![0; 75 * 19], vec![0; 75 * 19]);
	yuyv_to_i420(
		size,
		Yuyv {
			plane: plane(&bytes[..300 * 38], 300),
		},
		I420 {
			y: plane(&mut y, 150),
			cb: plane(&mut u, 75),
			cr: plane(&mut v, 75),
		},
	)
	.unwrap();
	all.extend([y, u, v]);

	for &filter in filters {
		// HorizontalBands direct (same height), HorizontalBands ring (different height),
		// and WideBands (steep horizontal & vertical reductions triggering Q14/Q18/Q22 vertical + Q26 horizontal).
		for (input, output) in [
			(Size { width: 192, height: 20 }, Size { width: 32, height: 20 }),
			(Size { width: 192, height: 24 }, Size { width: 32, height: 18 }),
			(
				Size {
					width: 320,
					height: 180,
				},
				Size { width: 8, height: 6 },
			),
			(
				Size {
					width: 128,
					height: 256,
				},
				Size { width: 4, height: 4 },
			),
		] {
			let (sw, sh) = (input.width, input.height);
			let (dw, dh) = (output.width, output.height);
			let (mut ly, mut luv) = (vec![0; dw * dh], vec![0; dw * dh / 2]);
			YuvScaler::new(input, output, filter)
				.unwrap()
				.scale_nv12(
					Nv12 {
						y: plane(&bytes[..sw * sh], sw),
						uv: plane(&bytes[..sw * sh / 2], sw),
					},
					Nv12 {
						y: plane(&mut ly, dw),
						uv: plane(&mut luv, dw),
					},
				)
				.unwrap();
			all.extend([ly, luv]);
		}
		for (input, output) in [
			(Size { width: 64, height: 17 }, Size { width: 2, height: 16 }),
			(
				Size {
					width: 257,
					height: 129,
				},
				Size { width: 5, height: 3 },
			),
		] {
			let mut dst = vec![0; output.width * output.height * 3];
			PackedScaler::new(input, output, filter)
				.unwrap()
				.scale(
					plane(&bytes[..input.width * input.height * 3], input.width * 3),
					plane(&mut dst, output.width * 3),
					Packed::Rgb,
				)
				.unwrap();
			all.push(dst);
		}
	}
	all
}
