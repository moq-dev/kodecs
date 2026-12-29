use crate::*;

fn plane<B>(data: B, stride: usize) -> Plane<B> {
	Plane { data, stride }
}

/// Every kernel's output for one picture whose sides leave a rest in each vector block.
fn outputs() -> Vec<Vec<u8>> {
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
	for filter in [Filter::Bilinear, Filter::CatmullRom] {
		for output in [Size { width: 47, height: 11 }, Size { width: 199, height: 61 }] {
			let mut dst = vec![0; output.width * output.height * 4];
			let to = plane(&mut dst[..], output.width * 4);
			let mut scaler = PackedScaler::new(size, output, filter).unwrap();
			scaler.scale(plane(&bytes, 600), to, Packed::Rgba).unwrap();
			all.push(dst);
		}
	}
	all
}

/// The other tests run what the CPU has. Whichever kernels run, nothing else may see a difference.
#[test]
fn both_instruction_sets_agree() {
	let best = outputs();
	assert!(!simd::allow_avx2(false));
	let base = outputs();
	simd::allow_avx2(true);
	assert!(best == base);
}

/// Independently bound the mass of the negative lobes to check the Q14 correction has room.
/// Summing in i32 also catches an overflowing correction to the largest Q14 tap.
#[test]
fn normalized_weights() {
	let small = (1..=32).flat_map(|src| (1..=32).map(move |dst| (src, dst)));
	for (src, dst) in small.chain([(1920, 1280), (641, 1920), (65536, 1), (65537, 3)]) {
		for cubic in [false, true] {
			let taps = api::count_taps(src, dst, cubic);
			let mut starts = vec![0; dst];
			let mut table = vec![0_i16; dst * taps];
			api::weigh(src, dst, cubic, taps, &mut starts, &mut table);
			for (at, row) in table.chunks_exact(taps).enumerate() {
				assert_eq!(row.iter().map(|&w| i32::from(w)).sum::<i32>(), 16384);
				let mut positive = 0.0;
				let mut negative = 0.0;
				for from in 0..src {
					let d = ((2 * from + 1) * dst).abs_diff((2 * at + 1) * src);
					let t = d as f64 / (2 * src.max(dst)) as f64;
					if !cubic {
						positive += (1.0 - t).max(0.0);
					} else if t < 1.0 {
						positive += (1.0 - t) * (1.0 + t - 1.5 * t * t);
					} else if t < 2.0 {
						negative += 0.5 * (t - 1.0) * (2.0 - t).powi(2);
					}
				}
				assert!(positive > 3.0 * negative, "{src} to {dst} at {at}");
			}
		}
	}
}
