#![forbid(unsafe_code)]

use kodecs_yuv::*;

mod reference;
use reference::FILTERS;

fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

#[derive(Default)]
struct Errors {
	max: [u8; 3],
	sum: u64,
	count: u64,
}

impl Errors {
	fn sample(&mut self, channel: usize, actual: u8, reference: f64) {
		let error = actual.abs_diff(reference.round().clamp(0., 255.) as u8);
		self.max[channel] = self.max[channel].max(error);
		self.sum += u64::from(error).pow(2);
		self.count += 1;
		assert!(error <= 1, "channel {channel}, got {actual} for {reference}");
	}

	fn report(&self, label: &str) {
		let psnr = 10. * (255. * 255. * self.count as f64 / self.sum as f64).log10();
		eprintln!("{label} {:?} {psnr:.2} dB over {} samples", self.max, self.count);
	}
}

fn pixels(n: usize, mut seed: u32) -> Vec<u8> {
	(0..n)
		.map(|_| {
			seed ^= seed << 13;
			seed ^= seed >> 17;
			seed ^= seed << 5;
			seed as u8
		})
		.collect()
}

fn padding(data: &[u8], width: usize, stride: usize) {
	for row in data.chunks(stride) {
		assert!(row[width..].iter().all(|&b| b == 77))
	}
}

// Derive the matrix directly from the ITU luma weights. Cover the residual
// vector cases, odd byte strides and a final row without padding.
#[test]
fn color() {
	for (matrix, kr, kb) in [
		(Matrix::Bt601, 0.299, 0.114),
		(Matrix::Bt709, 0.2126, 0.0722),
		(Matrix::Bt2020, 0.2627, 0.0593),
	] {
		for (range, black, ys, cs) in [(Range::Limited, 16., 219., 224.), (Range::Full, 0., 255., 255.)] {
			let color = Color { matrix, range };
			let kg = 1. - kr - kb;
			let mut enc = Errors::default();
			let mut dec = Errors::default();
			for (order, bpp, red) in [(Packed::Rgb, 3, 0), (Packed::Rgba, 4, 0), (Packed::Bgra, 4, 2)] {
				for w in [2, 4, 6, 8, 34, 68, 134] {
					for format in 0..3 {
						let rows = if format == 2 { 1 } else { 2 };
						let h = if rows == 1 { 17 } else { 18 };
						let size = Size { width: w, height: h };
						let stride = w * bpp + 3;
						let bytes = pixels(stride * h - 3, 129 + w as u32);
						let mut y = vec![77; (w + 1) * h - 1];
						let mut u = vec![77; (w / 2 + 2) * (h / rows) - 2];
						let mut v = vec![77; (w / 2 + 4) * (h / rows) - 4];
						let mut uv = vec![77; (w + 3) * (h / rows) - 3];
						let mut packed = vec![77; (2 * w + 1) * h - 1];
						let dst: Yuv<&mut [u8]> = match format {
							0 => Yuv::I420(I420 {
								y: plane(&mut y, w + 1),
								cb: plane(&mut u, w / 2 + 2),
								cr: plane(&mut v, w / 2 + 4),
							}),
							1 => Yuv::Nv12(Nv12 {
								y: plane(&mut y, w + 1),
								uv: plane(&mut uv, w + 3),
							}),
							_ => Yuv::Yuyv(Yuyv {
								plane: plane(&mut packed, 2 * w + 1),
							}),
						};
						from_rgb(size, plane(&bytes, stride), order, dst, color).unwrap();
						padding(&y, w, w + 1);
						padding(&u, w / 2, w / 2 + 2);
						padding(&v, w / 2, w / 2 + 4);
						padding(&uv, w, w + 3);
						padding(&packed, 2 * w, 2 * w + 1);
						let mut back = vec![77; bytes.len()];
						let src: Yuv<&[u8]> = match format {
							0 => Yuv::I420(I420 {
								y: plane(&y, w + 1),
								cb: plane(&u, w / 2 + 2),
								cr: plane(&v, w / 2 + 4),
							}),
							1 => Yuv::Nv12(Nv12 {
								y: plane(&y, w + 1),
								uv: plane(&uv, w + 3),
							}),
							_ => Yuv::Yuyv(Yuyv {
								plane: plane(&packed, 2 * w + 1),
							}),
						};
						to_rgb(size, src, plane(&mut back, stride), order, color).unwrap();
						padding(&back, w * bpp, stride);
						for j in (0..h).step_by(rows) {
							for i in (0..w).step_by(2) {
								let pos = j * (2 * w + 1) + 2 * i;
								let at = j / rows * (w + 3) + i;
								let (cb, cr) = match format {
									0 => (u[j / rows * (w / 2 + 2) + i / 2], v[j / rows * (w / 2 + 4) + i / 2]),
									1 => (uv[at], uv[at + 1]),
									_ => (packed[pos + 1], packed[pos + 3]),
								};
								let mut su = 0.;
								let mut sv = 0.;
								for row in j..j + rows {
									for col in i..i + 2 {
										let start = row * stride + col * bpp;
										let [r, g, b] = [red, 1, 2 - red].map(|k| f64::from(bytes[start + k]));
										let luma = kr * r + kg * g + kb * b;
										su += (b - luma) / (2. * (1. - kb));
										sv += (r - luma) / (2. * (1. - kr));
										let actual = if format == 2 {
											packed[pos + 2 * (col - i)]
										} else {
											y[row * (w + 1) + col]
										};
										enc.sample(0, actual, black + ys * luma / 255.);
										let l = (f64::from(actual) - black) * 255. / ys;
										let r = l + 2. * (1. - kr) * (f64::from(cr) - 128.) * 255. / cs;
										let b = l + 2. * (1. - kb) * (f64::from(cb) - 128.) * 255. / cs;
										let g = (l - kr * r - kb * b) / kg;
										for (ch, offset) in [red, 1, 2 - red].into_iter().enumerate() {
											dec.sample(ch, back[start + offset], [r, g, b][ch]);
										}
										if bpp == 4 {
											assert_eq!(back[start + 3], 255)
										}
									}
								}
								let factor = cs / (255. * (2 * rows) as f64);
								enc.sample(1, cb, 128. + su * factor);
								enc.sample(2, cr, 128. + sv * factor);
							}
						}
					}
				}
			}
			enc.report(&format!("{color:?} YUV"));
			dec.report(&format!("{color:?} RGB"));
		}
	}
}

/// A kernel as wide as the reduction, cut off at the borders and made to add up to one.
fn weights(x: usize, src: usize, dst: usize, filter: Filter) -> Vec<(usize, f64)> {
	if src == dst {
		return vec![(x, 1.)];
	}
	let sample = (src as f64 / dst as f64).max(1.);
	let centre = (x as f64 + 0.5) * src as f64 / dst as f64;
	let kernel = |t| reference::kernel(filter, t);
	let all: Vec<_> = (0..src)
		.map(|i| (i, kernel((i as f64 + 0.5 - centre).abs() / sample)))
		.filter(|w| w.1 != 0.)
		.collect();
	let total: f64 = all.iter().map(|w| w.1).sum();
	all.into_iter().map(|(i, w)| (i, w / total)).collect()
}

/// Check one plane of interleaved channels, and that its padding is untouched.
fn check_plane(
	errors: &mut Errors,
	(src, src_size, src_stride): (&[u8], Size, usize),
	(dst, dst_size, dst_stride): (&[u8], Size, usize),
	channels: usize,
	filter: Filter,
) {
	padding(dst, dst_size.width * channels, dst_stride);
	let across: Vec<_> = (0..dst_size.width)
		.map(|x| weights(x, src_size.width, dst_size.width, filter))
		.collect();
	for y in 0..dst_size.height {
		let down = weights(y, src_size.height, dst_size.height, filter);
		for (x, across) in across.iter().enumerate() {
			for channel in 0..channels {
				let mut sum = 0.;
				for (sy, wy) in &down {
					for (sx, wx) in across {
						sum += wy * wx * f64::from(src[sy * src_stride + sx * channels + channel]);
					}
				}
				errors.sample(channel.min(2), dst[y * dst_stride + x * channels + channel], sum);
			}
		}
	}
}

/// Enlarging, reducing a little or a lot, single axes, no change, and sides around the 16 and 32 of the vector blocks.
#[test]
fn planar_filters() {
	for filter in FILTERS {
		let mut errors = Errors::default();
		for (input, output) in [
			(Size { width: 2, height: 2 }, Size { width: 14, height: 10 }),
			(Size { width: 26, height: 14 }, Size { width: 26, height: 36 }),
			(Size { width: 38, height: 24 }, Size { width: 14, height: 24 }),
			(Size { width: 26, height: 24 }, Size { width: 6, height: 8 }),
			(Size { width: 52, height: 26 }, Size { width: 44, height: 42 }),
			(Size { width: 66, height: 98 }, Size { width: 34, height: 32 }),
			(Size { width: 18, height: 10 }, Size { width: 2, height: 2 }),
			(
				Size {
					width: 320,
					height: 180,
				},
				Size { width: 64, height: 36 },
			),
			(Size { width: 192, height: 34 }, Size { width: 32, height: 34 }),
			(Size { width: 192, height: 34 }, Size { width: 32, height: 22 }),
			(
				Size {
					width: 320,
					height: 180,
				},
				Size { width: 10, height: 6 },
			),
			(Size { width: 158, height: 6 }, Size { width: 4, height: 66 }),
			(Size { width: 6, height: 158 }, Size { width: 66, height: 4 }),
			(Size { width: 22, height: 34 }, Size { width: 22, height: 34 }),
		] {
			let (Size { width: sw, height: sh }, Size { width: dw, height: dh }) = (input, output);
			let half = |Size { width: w, height: h }: Size| Size {
				width: w / 2,
				height: h / 2,
			};
			let y = pixels((sw + 3) * sh - 3, 125);
			let uv = pixels((sw + 1) * sh / 2 - 1, 43);
			let every_other = |from: usize| -> Vec<u8> {
				uv.chunks(sw + 1)
					.flat_map(|row| row[from..sw].iter().step_by(2).copied())
					.collect()
			};
			let (u, v) = (every_other(0), every_other(1));
			let mut scaler = YuvScaler::new(input, output, filter).unwrap();

			let mut luma = vec![77; (dw + 3) * dh - 3];
			let mut chroma = vec![77; (dw + 5) * dh / 2 - 5];
			scaler
				.scale_nv12(
					Nv12 {
						y: plane(&y, sw + 3),
						uv: plane(&uv, sw + 1),
					},
					Nv12 {
						y: plane(&mut luma, dw + 3),
						uv: plane(&mut chroma, dw + 5),
					},
				)
				.unwrap();
			check_plane(&mut errors, (&y, input, sw + 3), (&luma, output, dw + 3), 1, filter);
			let halves = (half(input), half(output));
			check_plane(
				&mut errors,
				(&uv, halves.0, sw + 1),
				(&chroma, halves.1, dw + 5),
				2,
				filter,
			);

			// I420 has the same samples in other places.
			let mut same = vec![77; luma.len()];
			let mut a = vec![77; (dw / 2 + 1) * dh / 2 - 1];
			let mut b = a.clone();
			scaler
				.scale_i420(
					I420 {
						y: plane(&y, sw + 3),
						cb: plane(&u, sw / 2),
						cr: plane(&v, sw / 2),
					},
					I420 {
						y: plane(&mut same, dw + 3),
						cb: plane(&mut a, dw / 2 + 1),
						cr: plane(&mut b, dw / 2 + 1),
					},
				)
				.unwrap();
			assert_eq!(same, luma);
			for plane in [&a, &b] {
				padding(plane, dw / 2, dw / 2 + 1);
			}
			for row in 0..dh / 2 {
				for x in 0..dw / 2 {
					let at = row * (dw / 2 + 1) + x;
					let pair = row * (dw + 5) + 2 * x;
					assert_eq!([a[at], b[at]], chroma[pair..pair + 2]);
				}
			}
		}
		errors.report(&format!("{filter:?} planar"));
	}
}

/// Packed pixels may have odd sides, and alpha is a channel like the others.
#[test]
fn packed_filters() {
	for filter in FILTERS {
		let mut errors = Errors::default();
		for (input, output) in [
			(Size { width: 1, height: 1 }, Size { width: 3, height: 5 }),
			(Size { width: 31, height: 7 }, Size { width: 1, height: 1 }),
			(Size { width: 47, height: 33 }, Size { width: 17, height: 19 }),
			(Size { width: 133, height: 65 }, Size { width: 37, height: 21 }),
			(Size { width: 1536, height: 3 }, Size { width: 1, height: 63 }),
			(Size { width: 3, height: 1536 }, Size { width: 63, height: 1 }),
			(Size { width: 257, height: 7 }, Size { width: 5, height: 69 }),
			(Size { width: 7, height: 257 }, Size { width: 69, height: 5 }),
			(Size { width: 16, height: 9 }, Size { width: 33, height: 47 }),
		] {
			let mut scaler = PackedScaler::new(input, output, filter).unwrap();
			for layout in [Packed::Rgb, Packed::Rgba, Packed::Bgra] {
				let channels = if layout == Packed::Rgb { 3 } else { 4 };
				let strides = (input.width * channels + 5, output.width * channels + 3);
				let src = pixels(strides.0 * input.height - 5, 77 + input.width as u32);
				let mut dst = vec![77; strides.1 * output.height - 3];
				scaler
					.scale(plane(&src, strides.0), plane(&mut dst, strides.1), layout)
					.unwrap();
				check_plane(
					&mut errors,
					(&src, input, strides.0),
					(&dst, output, strides.1),
					channels,
					filter,
				);
			}
		}
		errors.report(&format!("{filter:?} packed"));
	}
}

/// A pattern finer than the output can show has to come out as its mean, and not as whichever lines the centres hit.
#[test]
fn reduction_does_not_alias() {
	let (input, output) = (
		Size {
			width: 192,
			height: 192,
		},
		Size { width: 64, height: 64 },
	);
	for filter in FILTERS {
		let mut scaler = YuvScaler::new(input, output, filter).unwrap();
		for is_vertical in [false, true] {
			let src: Vec<u8> = (0..192 * 192)
				.map(|i| {
					if (if is_vertical { i / 192 } else { i % 192 }) % 3 == 1 {
						255
					} else {
						0
					}
				})
				.collect();
			let mut dst = vec![0; 64 * 64];
			let mut errors = Errors::default();
			let mut chroma = [vec![0; 32 * 32], vec![0; 32 * 32]];
			let [u, v] = &mut chroma;
			let grey = vec![128; 96 * 96];
			scaler
				.scale_i420(
					I420 {
						y: plane(&src, 192),
						cb: plane(&grey, 96),
						cr: plane(&grey, 96),
					},
					I420 {
						y: plane(&mut dst, 64),
						cb: plane(u, 32),
						cr: plane(v, 32),
					},
				)
				.unwrap();
			check_plane(&mut errors, (&src, input, 192), (&dst, output, 64), 1, filter);
			assert!(chroma.concat().iter().all(|&x| x == 128));
			// The cut at the borders tips the balance there.
			for (at, &x) in dst.iter().enumerate() {
				let along = if is_vertical { at / 64 } else { at % 64 };
				assert!(
					!(2..62).contains(&along) || (84..=86).contains(&x),
					"{filter:?} left {x} at {at}"
				);
			}
		}
	}
}

/// Reductions far beyond 31 to 1, up to the longest side on one pixel. The other side is short, as each is filtered by itself.
const LARGE: [(Size, Size); 11] = [
	(
		Size {
			width: 480,
			height: 120,
		},
		Size { width: 2, height: 1 },
	),
	(Size { width: 960, height: 16 }, Size { width: 4, height: 4 }),
	(Size { width: 16, height: 960 }, Size { width: 4, height: 4 }),
	(
		Size {
			width: 3840,
			height: 30,
		},
		Size { width: 16, height: 9 },
	),
	(
		Size {
			width: 1920,
			height: 18,
		},
		Size { width: 1, height: 1 },
	),
	(
		Size {
			width: 18,
			height: 1080,
		},
		Size { width: 1, height: 1 },
	),
	(
		Size {
			width: 65536,
			height: 3,
		},
		Size { width: 1, height: 2 },
	),
	(
		Size {
			width: 65536,
			height: 1,
		},
		Size { width: 3, height: 1 },
	),
	(
		Size {
			width: 65535,
			height: 1,
		},
		Size { width: 130, height: 1 },
	),
	(
		Size {
			width: 3,
			height: 65536,
		},
		Size { width: 2, height: 1 },
	),
	(
		Size {
			width: 1,
			height: 65535,
		},
		Size { width: 1, height: 130 },
	),
];

/// Light exactly the samples that would round up at Q14. Compute the dot product
/// just once, since the other axis replicates the result across the entire output.
#[test]
fn extreme_reductions() {
	const N: usize = 65536;
	let wide = Size { width: N, height: 1 };
	let tall = Size { width: 1, height: N };
	for filter in FILTERS {
		let mut src = vec![0; 3 * N];
		let (mut sum, mut rounded, mut reference) = (0., 0., 0.);
		for (at, weight) in weights(0, N, 1, filter) {
			sum += weight;
			let next = (sum * 16384.).round() / 16384.;
			if next - rounded > weight {
				src[3 * at] = 255;
				reference += 255. * weight;
			}
			rounded = next;
		}
		let mut errors = Errors::default();
		for (input, output) in [(wide, tall), (tall, wide)] {
			let mut scaler = PackedScaler::new(input, output, filter).unwrap();
			let mut dst = vec![77; src.len()];
			scaler
				.scale(
					plane(&src, 3 * input.width),
					plane(&mut dst, 3 * output.width),
					Packed::Rgb,
				)
				.unwrap();
			for pixel in dst.as_chunks::<3>().0 {
				errors.sample(0, pixel[0], reference);
				assert_eq!(pixel[1..], [0, 0]);
			}
		}
	}
}

/// Flat areas keep their level at any ratio. Rounding in each tap once made 128 a cliff.
fn flat_areas(filter: Filter) {
	for (input, output) in LARGE.into_iter().chain([
		(Size { width: 62, height: 62 }, Size { width: 2, height: 2 }),
		(Size { width: 5, height: 7 }, Size { width: 40, height: 33 }),
	]) {
		let mut scaler = PackedScaler::new(input, output, filter).unwrap();
		// Each channel is filtered by itself, so it can have a level of its own.
		for levels in [[0, 1, 126, 127], [128, 129, 254, 255]] {
			let src = levels.repeat(input.width * input.height);
			let mut dst = vec![77; output.width * output.height * 4];
			scaler
				.scale(
					plane(&src, input.width * 4),
					plane(&mut dst, output.width * 4),
					Packed::Rgba,
				)
				.unwrap();
			assert!(
				dst.as_chunks().0.iter().all(|x| *x == levels),
				"{filter:?} {input:?} to {output:?} turned {levels:?} into {dst:?}"
			);
		}
	}
}

/// Noise, a ramp, an edge, and stripes that could beat with how the few units of weight fall on so many samples.
fn large_reductions(filter: Filter) {
	let mut errors = Errors::default();
	for (input, output) in LARGE {
		let mut scaler = PackedScaler::new(input, output, filter).unwrap();
		let longest = input.width.max(input.height);
		let stripe = |at: usize, period: usize| if at % period < period / 2 { 255 } else { 0 };
		let noise = pixels(input.width * input.height, 321);
		for picture in 0..3 {
			let src: Vec<u8> = (0..input.width * input.height)
				.flat_map(|i| {
					let at = if input.width >= input.height {
						i % input.width
					} else {
						i / input.width
					};
					match picture {
						0 => [
							noise[i],
							(at * 255 / longest) as u8,
							if at < longest / 2 { 0 } else { 255 },
							stripe(at, 2),
						],
						1 => [stripe(at, 3), stripe(at, 4), stripe(at + 1, 4), stripe(at, 5)],
						_ => [stripe(at, 7), stripe(at, 8), stripe(at + 2, 8), stripe(at, 16)],
					}
				})
				.collect();
			let mut dst = vec![77; output.width * output.height * 4];
			let strides = (input.width * 4, output.width * 4);
			scaler
				.scale(plane(&src, strides.0), plane(&mut dst, strides.1), Packed::Rgba)
				.unwrap();
			check_plane(
				&mut errors,
				(&src, input, strides.0),
				(&dst, output, strides.1),
				4,
				filter,
			);
		}
	}
	errors.report(&format!("{filter:?} large"));
}

#[test]
fn flat_areas_bilinear() {
	flat_areas(Filter::Bilinear);
}

#[test]
fn flat_areas_catmull_rom() {
	flat_areas(Filter::CatmullRom);
}

#[test]
fn large_reductions_bilinear() {
	large_reductions(Filter::Bilinear);
}

#[test]
fn large_reductions_catmull_rom() {
	large_reductions(Filter::CatmullRom);
}

#[test]
fn flat_areas_mitchell() {
	flat_areas(Filter::Mitchell);
}

#[test]
fn flat_areas_lanczos3() {
	flat_areas(Filter::Lanczos3);
}

#[test]
fn large_reductions_mitchell() {
	large_reductions(Filter::Mitchell);
}

#[test]
fn large_reductions_lanczos3() {
	large_reductions(Filter::Lanczos3);
}

/// Even an 80:1 reduction can exceed one level at Q14. Light samples whose
/// two-dimensional weight would round down at the selected output pixel.
#[test]
fn cubic_thumbnail_rounding() {
	let input = Size {
		width: 1280,
		height: 720,
	};
	let output = Size { width: 16, height: 10 };
	let window = |pixel, src, dst| {
		let mut sum = 0.;
		let mut previous = 0.;
		weights(pixel, src, dst, Filter::CatmullRom)
			.into_iter()
			.map(move |(at, w)| {
				sum += w;
				let rounded = (sum * 16384.).round() / 16384.;
				let quantized = rounded - previous;
				previous = rounded;
				(at, w, quantized)
			})
			.collect::<Vec<_>>()
	};
	let across = window(7, input.width, output.width);
	let down = window(4, input.height, output.height);
	let mut src = vec![0; input.width * input.height * 3];
	let mut reference = 0.;
	for (y, wy, qy) in down {
		for &(x, wx, qx) in &across {
			if wx * wy > qx * qy {
				src[3 * (y * input.width + x)] = 254;
				reference += 254. * wx * wy;
			}
		}
	}
	let mut dst = vec![0; output.width * output.height * 3];
	PackedScaler::new(input, output, Filter::CatmullRom)
		.unwrap()
		.scale(
			plane(&src, 3 * input.width),
			plane(&mut dst, 3 * output.width),
			Packed::Rgb,
		)
		.unwrap();
	Errors::default().sample(0, dst[3 * (4 * output.width + 7)], reference);
}
