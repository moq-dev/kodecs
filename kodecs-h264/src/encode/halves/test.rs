use super::*;
use crate::decode::mc::each_vectors;
use crate::rng::Rng;

/// Blocks match [`mc::predict`]'s, which filters each from the picture, at every fraction and size,
/// on either side of the padding's edge and the bands', in pictures as small as one macroblock.
#[test]
fn blocks_match_the_interpolation() {
	let mut rng = Rng::new(7);
	let mc = mc::Kernels::Simd;
	for (width, height) in [(16, 16), (32, 176), (208, 48)] {
		let mut plane = Plane::allocate(width, height).unwrap();
		let mut halves = Halves::new(&plane);
		for n in 0..6000 {
			if n % 3000 == 0 {
				plane.data.fill_with(|| rng.next() as u8);
				plane.extend();
				// Interpolating each block of the second.
				halves.reset(&vec![width / 16 * usize::from(n == 0); height / 16], width / 16);
				#[cfg(not(target_arch = "wasm32"))]
				if height == 48 {
					let stop = AtomicBool::new(false);
					std::thread::scope(|scope| {
						(0..3).for_each(|_| {
							_ = scope.spawn(|| halves.fill(&plane, &stop).unwrap());
						});
					});
				}
			}
			let size = [(16, 16), (16, 8), (8, 16), (8, 8)][n / 16 % 4];
			let mut pick = |len: usize, size: usize, fraction: usize| {
				let at = 8 * rng.below(((len - size) / 8 + 1) as u64) as usize;
				// To 8 samples past the padding on either side.
				let reach = (len + 2 * PAD + 16 - size + 1) as u64;
				let to = rng.below(reach) as i32 - PAD as i32 - 8;
				(at, 4 * (to - at as i32) + fraction as i32)
			};
			let (x, mvx) = pick(width, size.0, n % 4);
			let (y, mvy) = pick(height, size.1, n / 4 % 4);
			let mut want = [0; 256];
			mc::predict(&mc, &mut want, 16, &plane, x, y, size.0, size.1, mvx, mvy);
			let mut scratch = [0; 256];
			let got = halves.block(&plane, (x, y), size, [mvx, mvy], &mut scratch);
			let mut out = [0; 256];
			halves.predict(&plane, (x, y), size, [mvx, mvy], &mut out, 16);
			assert!(
				out == want,
				"{size:?} at ({x}, {y}) by ({mvx}, {mvy}) in {width}x{height}"
			);
			for row in 0..size.1 {
				assert_eq!(
					&got.data[row * got.stride..][..size.0],
					&want[16 * row..][..size.0],
					"row {row} of {size:?} at ({x}, {y}) by ({mvx}, {mvy}) in {width}x{height}"
				);
			}
		}
	}
}

/// The half samples `b`, `h`, and `j` of the whole sample at `at` of `src` (8-4 to 8-9).
fn scalar(src: &[u8], stride: usize, at: usize) -> [u8; 3] {
	let tap = |s: [i32; 6]| s[0] - 5 * s[1] + 20 * s[2] + 20 * s[3] - 5 * s[4] + s[5];
	// The first tap is two samples before the first of two to filter between.
	let from = at - 2 * stride - 2;
	let across = |y: usize| tap(std::array::from_fn(|x| src[from + y * stride + x].into()));
	let clip = |v: i32| v.clamp(0, 255) as u8;
	[
		clip((across(2) + 16) >> 5),
		clip((tap(std::array::from_fn(|y| src[from + y * stride + 2].into())) + 16) >> 5),
		clip((tap(std::array::from_fn(across)) + 512) >> 10),
	]
}

/// Every half sample matches the scalar twin's, for any width, rows and samples, and for the furthest
/// ones apart, whose sums reach furthest, and nothing else is written.
#[test]
fn interpolation_matches_the_scalar_twin() {
	each_vectors(|vectors| {
		let mut rng = Rng::new(3);
		for n in 0..400 {
			let (stride, rows) = (37 + rng.below(100) as usize, rng.below(8) as usize);
			let first = 2 + rng.below(3) as usize;
			let kind = n % 3;
			let flip = 255 * rng.below(2) as u8;
			let src: Vec<u8> = (0..stride * (first + rows + 3))
				.map(|i| match kind {
					0 => rng.next() as u8,
					1 => 255 * rng.below(2) as u8,
					// Rows and columns 1 and 4 of six against the rest: the sum of the center sample passes
					// both ends of a word on the way.
					_ => {
						let [x, y] = [i % stride, i / stride].map(|at| [1, 4].contains(&(at % 6)));
						(255 * u8::from(x ^ y)) ^ flip
					}
				})
				.collect();
			let mut sums = vec![rng.next() as i16; 6 * stride];
			let mut out = vec![7; 3 * stride * rows];
			assert!(crate::api::interpolate(&src, stride, first, rows, &mut sums, &mut out));
			for (i, &got) in out.iter().enumerate() {
				let (x, kind, y) = (i % stride, i / stride % 3, i / stride / 3);
				let want = if (2..stride - 3).contains(&x) {
					scalar(&src, stride, (first + y) * stride + x)[kind]
				} else {
					7
				};
				assert_eq!(got, want, "{vectors:?}: kind {kind} at ({x}, {y}) of {stride}");
			}
		}
	});
}

/// Interpolation refuses a footprint, sums, or a place for its samples that isn't all there.
#[test]
fn interpolation_refuses_missing_samples() {
	let stride = 40;
	let run = |src: usize, first: usize, sums: usize, out: usize| {
		let (mut sums, mut out) = (vec![5; sums], vec![7; out]);
		let done = crate::api::interpolate(&vec![0; src], stride, first, 4, &mut sums, &mut out);
		assert!(done || sums.iter().all(|&v| v == 5) && out.iter().all(|&v| v == 7));
		done
	};
	let (src, sums, out) = (9 * stride, 6 * stride, 12 * stride);
	assert!(run(src, 2, sums, out));
	assert!(!run(src - 1, 2, sums, out));
	assert!(!run(src, 1, sums, out));
	assert!(!run(src, 3, sums, out));
	assert!(!run(src, usize::MAX, sums, out));
	assert!(!run(src, 2, sums - 1, out));
	assert!(!run(src, 2, sums, out - 1));
}
