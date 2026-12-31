use super::*;

#[test]
fn forced_sse2_survives_cpu_detection() {
	let forced = with_vectors(Vectors::Sse2, || {
		// Complete another probe while the override is active, without relying on timing.
		assert!(crate::simd_runtime::allow_avx2(true));
		assert!(!crate::simd::choice::has_avx2());
	});
	with_vectors(Vectors::Widest, || assert_eq!(crate::simd::choice::has_avx2(), forced));
}

/// A rejected dual-plane block must leave both destinations unchanged, even
/// when it is the second plane that ends one byte early.
#[test]
fn rejects_invalid_footprints_without_writing() {
	use crate::api::{Block as Region, chroma_pair, luma};
	let src = [2; 22 * 22];
	let mut a = [1; 256];
	let mut b = [3; 256];
	let block = Region {
		width: 16,
		height: 16,
		at: 0,
		dst_stride: 16,
		src_stride: 22,
	};
	assert!(!luma(&mut a, &src[1..], block, 2, 2, Write::Put));
	assert!(!luma(&mut a[1..], &src, block, 2, 2, Write::Put));
	for huge in [
		Region {
			at: usize::MAX,
			..block
		},
		Region {
			width: usize::MAX,
			..block
		},
		Region {
			height: usize::MAX,
			..block
		},
	] {
		assert!(!luma(&mut a, &src, huge, 0, 0, Write::Put));
	}
	let chroma = Region {
		width: 8,
		height: 8,
		at: 0,
		dst_stride: 8,
		src_stride: 9,
	};
	assert!(!chroma_pair(&mut a, &mut b, &src, &src[..80], chroma, 1, 1, Write::Put));
	assert!(!chroma_pair(&mut a, &mut b[..63], &src, &src, chroma, 1, 1, Write::Put));
	assert_eq!(a, [1; 256]);
	assert_eq!(b, [3; 256]);
}

/// A block's one check stands in for a check at each kernel, so a plane whose fields lie about its
/// samples, or a short destination, panics rather than reading or writing outside them.
#[test]
fn interpolate_refuses_blocks_outside_its_planes() {
	let kernels = Kernels::Simd;
	let refuses = |plane: &Plane, len: usize, stride: usize, block: Block| {
		let mut dst = vec![0u8; len];
		let run = || interpolate(&kernels, Write::Put, &mut dst, stride, plane, block, [2, 2]);
		std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err()
	};
	let plane = Plane::allocate(32, 32).unwrap();
	let block = Block {
		x: 8,
		y: 8,
		w: 16,
		h: 16,
	};
	assert!(!refuses(&plane, 15 * 20 + 16, 20, block));
	assert!(refuses(&plane, 15 * 20 + 15, 20, block), "a short destination");
	assert!(refuses(&plane, 16 * 16, 15, block), "overlapping rows");
	assert!(
		refuses(&plane, 16 * 16, usize::MAX / 8, block),
		"a stride that overflows"
	);
	assert!(refuses(&plane, 32 * 32, 32, Block { w: 32, ..block }), "a wide block");
	assert!(refuses(&plane, 32 * 32, 16, Block { h: 17, ..block }), "a tall block");
	assert!(refuses(&plane, 256, 16, Block { h: 0, ..block }), "an empty block");
	let mut short = plane.clone();
	short.data.truncate(plane.stride * 40);
	assert!(refuses(&short, 256, 16, block), "a short plane");
	let mut tall = plane.clone();
	// Far past the plane, on 32 bits too.
	tall.height = 1 << (usize::BITS - 24);
	assert!(
		refuses(
			&tall,
			256,
			16,
			Block {
				y: 1 << (usize::BITS - 25),
				..block
			}
		),
		"a plane shorter than its height"
	);
}

/// Every kernel set, with every width of vector, matches Table 8-12 worked a sample at a time from the
/// spec's equations, at every fraction, for blocks inside, across, and past the padding, stored and averaged.
#[test]
fn interpolate_matches_the_equations() {
	each_vectors(matches_the_equations);
}

fn matches_the_equations(vectors: Vectors) {
	let kernels = [Kernels::Scalar, Kernels::Simd];
	let mut rng = crate::rng::Rng::new(5);
	let (width, height) = (24, 20);
	let mut plane = Plane::allocate(width, height).unwrap();
	// Extremes as well as noise, so the filters clip both ways.
	for y in 0..height {
		for x in 0..width {
			let noise = rng.next() as u8;
			plane.data[(y + PAD) * plane.stride + x + PAD] = [0, 255, noise, noise][rng.below(4) as usize];
		}
	}
	plane.extend();
	let full = |x: i64, y: i64| {
		let (x, y) = (x.clamp(0, width as i64 - 1), y.clamp(0, height as i64 - 1));
		i64::from(plane.data[(y as usize + PAD) * plane.stride + x as usize + PAD])
	};
	let taps = |p: [i64; 6]| p[0] - 5 * p[1] + 20 * p[2] + 20 * p[3] - 5 * p[4] + p[5];
	let around = [-2, -1, 0, 1, 2, 3];
	let across = |x: i64, y: i64| taps(around.map(|i| full(x + i, y)));
	let half = |v: i64| ((v + 16) >> 5).clamp(0, 255);
	let sample = |x: i64, y: i64, fraction: (i32, i32)| {
		let mean = |p: i64, q: i64| (p + q + 1) >> 1;
		let (b, s) = (half(across(x, y)), half(across(x, y + 1)));
		let down = |x: i64| half(taps(around.map(|i| full(x, y + i))));
		let (h, m) = (down(x), down(x + 1));
		let j = ((taps(around.map(|i| across(x, y + i))) + 512) >> 10).clamp(0, 255);
		match fraction {
			(0, 0) => full(x, y),
			(0, 1) => mean(full(x, y), h),
			(0, 2) => h,
			(0, 3) => mean(full(x, y + 1), h),
			(1, 0) => mean(full(x, y), b),
			(1, 1) => mean(b, h),
			(1, 2) => mean(h, j),
			(1, 3) => mean(h, s),
			(2, 0) => b,
			(2, 1) => mean(b, j),
			(2, 2) => j,
			(2, 3) => mean(j, s),
			(3, 0) => mean(full(x + 1, y), b),
			(3, 1) => mean(b, m),
			(3, 2) => mean(j, m),
			_ => mean(s, m),
		}
	};
	for round in 0..1600 {
		let fraction = (round % 4, round / 4 % 4);
		let [w, h] = [(); 2].map(|()| [4, 8, 16][rng.below(3) as usize]);
		let block = Block {
			x: rng.below(9) as usize,
			y: rng.below(5) as usize,
			w,
			h,
		};
		let mut whole = || rng.below(120) as i32 - 60;
		let (dx, dy) = (whole(), whole());
		let mv = [4 * dx + fraction.0, 4 * dy + fraction.1];
		let stride = w + rng.below(9) as usize;
		let before: Vec<u8> = (0..(h - 1) * stride + w).map(|_| rng.next() as u8).collect();
		for write in [Write::Put, Write::Average] {
			let mut want = before.clone();
			for y in 0..h {
				for x in 0..w {
					let at = (block.x + x) as i64 + i64::from(dx);
					let v = sample(at, (block.y + y) as i64 + i64::from(dy), fraction);
					let dst = &mut want[y * stride + x];
					*dst = match write {
						Write::Put => v,
						Write::Average => (i64::from(*dst) + v + 1) >> 1,
					} as u8;
				}
			}
			for kernels in &kernels {
				let mut got = before.clone();
				interpolate(kernels, write, &mut got, stride, &plane, block, mv);
				assert_eq!(got, want, "{vectors:?}, {kernels:?}, {write:?}, {block:?}, {mv:?}");
			}
		}
	}
}

/// Padding replicates the nearest picture sample, as 8-228 and 8-229 clip coordinates.
#[test]
fn extend_replicates_edges() {
	let mut rng = crate::rng::Rng::new(3);
	for (width, height) in [(1, 1), (3, 5), (16, 16), (37, 9)] {
		let mut plane = Plane::allocate(width, height).unwrap();
		for y in 0..height {
			for x in 0..width {
				plane.data[(y + PAD) * plane.stride + x + PAD] = rng.next() as u8;
			}
		}
		plane.extend();
		for row in 0..height + 2 * PAD {
			for col in 0..plane.stride {
				let sy = row.saturating_sub(PAD).min(height - 1);
				let sx = col.saturating_sub(PAD).min(width - 1);
				assert_eq!(
					plane.data[row * plane.stride + col],
					plane.data[(sy + PAD) * plane.stride + sx + PAD],
					"{width}x{height} at ({col}, {row})"
				);
			}
		}
	}
}
