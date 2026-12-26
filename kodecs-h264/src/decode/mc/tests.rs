use super::*;

/// Check the last byte of the footprint without allocating a plane as large as the address space.
#[test]
fn footprint_at_the_address_limit() {
	let end = usize::MAX;
	for extra in [0, 5, 6] {
		let side = 16 + usize::from(extra);
		let start = end - ((side - 1) * 32 + side);
		assert!(within(256, 16, end, start, 32, [16, 16], extra));
		assert!(!within(256, 16, end, start + 1, 32, [16, 16], extra));
	}
	assert!(!within(256, 16, end, 0, 32, [end, 16], 6));
	assert!(!within(256, 16, end, 0, 32, [16, end], 6));
}

/// The direct kernel entry point used by tests checks its own arguments.
#[test]
#[should_panic(expected = "outside the kernels' contract")]
fn filter_refuses_a_short_destination() {
	let src = vec![0u8; 64 * 64];
	let mut dst = [0u8; 16];
	Kernels::detect().filter(Filter::Hv, Write::Put, &mut dst, 16, &src, 0, 64, [16, 16]);
}

/// A block's one check stands in for a check at each kernel, so a plane whose fields lie about its
/// samples, or a short destination, panics rather than reading or writing outside them.
#[test]
fn interpolate_refuses_blocks_outside_its_planes() {
	let kernels = Kernels::detect();
	let refuses = |plane: &Plane, len: usize, stride: usize, block: Block| {
		let mut dst = vec![0u8; len];
		let run = || interpolate(&kernels, Write::Put, &mut dst, stride, plane, block, [2, 2]);
		std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err()
	};
	let plane = Plane::new(32, 32);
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
	tall.height = 1 << 40;
	assert!(
		refuses(&tall, 256, 16, Block { y: 1 << 39, ..block }),
		"a plane shorter than its height"
	);
}

/// Every kernel set matches Table 8-12 worked a sample at a time from the spec's equations, at every
/// fraction, for blocks inside, across, and past the padding, stored and averaged.
#[test]
fn interpolate_matches_the_equations() {
	let sets = [Set::Scalar, Set::Portable, Set::Baseline, Set::Intrinsics, Set::Asm];
	let kernels: Vec<_> = sets.into_iter().filter_map(Kernels::new).collect();
	let mut rng = crate::rng::Rng::new(5);
	let (width, height) = (24, 20);
	let mut plane = Plane::new(width, height);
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
				assert_eq!(got, want, "{:?}, {write:?}, {block:?}, {mv:?}", kernels.set);
			}
		}
	}
}

/// Padding replicates the nearest picture sample, as 8-228 and 8-229 clip coordinates.
#[test]
fn extend_replicates_edges() {
	let mut rng = crate::rng::Rng::new(3);
	for (width, height) in [(1, 1), (3, 5), (16, 16), (37, 9)] {
		let mut plane = Plane::new(width, height);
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
