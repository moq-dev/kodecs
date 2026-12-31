use super::*;
use crate::rng::Rng;

/// One sample of an `n` wide block from its references, by the equations of 8.3.1.2.1 to
/// 8.3.1.2.9, which 8.3.2.2.2 to 8.3.2.2.10 repeat for 8x8 blocks.
fn sample(n: i32, mode: u8, edges: Edges, (x, y): (i32, i32), top: &[i32], left: &[i32], corner: i32) -> i32 {
	let t = |i: i32| if i < 0 { corner } else { top[i.min(2 * n - 1) as usize] };
	let l = |i: i32| if i < 0 { corner } else { left[i.min(n - 1) as usize] };
	let filter3 = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
	let mean = |a: i32, b: i32| (a + b + 1) >> 1;
	// Vertical-right, or horizontal-down with the coordinates and edges transposed.
	let down = |x: i32, y: i32, t: &dyn Fn(i32) -> i32, l: &dyn Fn(i32) -> i32| {
		let (z, i) = (2 * x - y, x - (y >> 1));
		match z {
			0.. if z % 2 == 0 => mean(t(i - 1), t(i)),
			0.. => filter3(t(i - 2), t(i - 1), t(i)),
			-1 => filter3(l(0), corner, t(0)),
			_ => filter3(l(-z - 1), l(-z - 2), l(-z - 3)),
		}
	};
	// Vertical-left, or horizontal-up with the coordinates and edges transposed.
	let along = |x: i32, y: i32, e: &dyn Fn(i32) -> i32| {
		let i = x + (y >> 1);
		if y % 2 == 0 {
			mean(e(i), e(i + 1))
		} else {
			filter3(e(i), e(i + 1), e(i + 2))
		}
	};
	let sum = |edge: &[i32]| edge[..n as usize].iter().sum::<i32>();
	match mode {
		0 => t(x),
		1 => l(y),
		2 => match (edges.top, edges.left) {
			(true, true) => (sum(top) + sum(left) + n) / (2 * n),
			(true, false) => (sum(top) + n / 2) / n,
			(false, true) => (sum(left) + n / 2) / n,
			(false, false) => 128,
		},
		3 => filter3(t(x + y), t(x + y + 1), t(x + y + 2)),
		4 if x > y => filter3(t(x - y - 2), t(x - y - 1), t(x - y)),
		4 if x < y => filter3(l(y - x - 2), l(y - x - 1), l(y - x)),
		4 => filter3(t(0), corner, l(0)),
		5 => down(x, y, &t, &l),
		6 => down(y, x, &l, &t),
		7 => along(x, y, &t),
		_ => along(y, x, &l),
	}
}

/// Filters an edge's references (8.3.2.2.1), `prev` before its first and its last repeated.
fn filtered(edge: &[i32], prev: i32) -> Vec<i32> {
	(0..edge.len())
		.map(|i| {
			let prev = if i == 0 { prev } else { edge[i - 1] };
			(prev + 2 * edge[i] + edge.get(i + 1).unwrap_or(&edge[i]) + 2) >> 2
		})
		.collect()
}

/// Every mode, with every set of available neighbours, matches the equations, or fails for want of
/// a neighbour, and leaves the samples around the block alone.
#[test]
fn matches_equations() {
	crate::decode::mc::each_vectors(|_| check_matches_equations());
}

fn check_matches_equations() {
	let mut rng = Rng::new(7);
	for _ in 0..200_000 {
		let n = [4usize, 8][rng.below(2) as usize];
		let mode = rng.below(9) as u8;
		let on = rng.next();
		let edges = Edges {
			left: on & 1 != 0,
			top: on & 2 != 0,
			top_left: on & 4 != 0,
			top_right: on & 8 != 0,
		};
		let mut plane = Plane::allocate(16, 16).unwrap();
		let (x, y) = (rng.below(17 - n as u64) as usize, rng.below(17 - n as u64) as usize);
		// The block and all around it.
		let around = |r: usize| (0..4 * n).map(move |c| (r, c));
		let index = |stride: usize, (r, c): (usize, usize)| (y + PAD + r - n) * stride + x + PAD + c - n;
		let stride = plane.stride;
		for cell in (0..3 * n).flat_map(around) {
			plane.data[index(stride, cell)] = rng.next() as u8;
		}
		let read = |r: usize, c: usize| i32::from(plane.data[index(stride, (r, c))]);
		let mut top: Vec<_> = (0..2 * n).map(|i| read(n - 1, n + i)).collect();
		if !edges.top_right {
			let last = top[n - 1];
			top[n..].fill(last);
		}
		let mut left: Vec<_> = (0..n).map(|j| read(n + j, n - 1)).collect();
		let mut corner = read(n - 1, n - 1);
		if n == 8 {
			let (top0, left0) = (top[0], left[0]);
			let or = |on: bool, sample: i32, other: i32| if on { sample } else { other };
			top = filtered(&top, or(edges.top_left, corner, top0));
			left = filtered(&left, or(edges.top_left, corner, left0));
			corner = (or(edges.top, top0, corner) + 2 * corner + or(edges.left, left0, corner) + 2) >> 2;
		}
		let needs = match mode {
			0 | 3 | 7 => edges.top,
			1 | 8 => edges.left,
			2 => true,
			_ => edges.top && edges.left && edges.top_left,
		};
		let mut want = plane.data.clone();
		if needs {
			for (r, c) in (0..n).flat_map(|r| (0..n).map(move |c| (r, c))) {
				let v = sample(n as i32, mode, edges, (c as i32, r as i32), &top, &left, corner);
				want[index(stride, (n + r, n + c))] = v as u8;
			}
		}
		let predict = if n == 4 { pred4x4 } else { pred8x8 };
		let got = predict(&mut plane, x, y, mode, edges);
		assert_eq!(got.is_ok(), needs, "{n}x{n}, mode {mode}, {edges:?}");
		assert!(plane.data == want, "{n}x{n}, mode {mode}, {edges:?}");
	}
}

#[test]
fn neighbours_in_scan_order() {
	use crate::decode::macroblock::raster;
	// The scan order of the 4x4 block at column `x` and row `y` (6.4.3).
	let blk_index = |x: usize, y: usize| 4 * (y / 2 * 2 + x / 2) + y % 2 * 2 + x % 2;
	for flags in 0..16 {
		let neighbours = [1, 2, 4, 8].map(|bit| flags & bit != 0);
		let [a, b, c, d] = neighbours;
		for step in [1, 2] {
			for blk in (0..16).step_by(step * step) {
				let (x, y) = (raster(blk) % 4, raster(blk) / 4);
				let right = x + step;
				let top_right = match (y, right) {
					(0, 4) => c,
					(0, _) => b,
					(_, 4) => false,
					_ => blk_index(right, y - 1) < blk,
				};
				let top_left = match (x, y) {
					(0, 0) => d,
					(0, _) => a,
					(_, 0) => b,
					_ => true,
				};
				assert_eq!(
					Edges::block(blk, step, neighbours),
					Edges {
						left: x > 0 || a,
						top: y > 0 || b,
						top_left,
						top_right,
					}
				);
			}
		}
	}
	for (blk, step) in [(1, 2), (16, 1), (0, 0), (0, 3), (usize::MAX, 2)] {
		assert!(api::block_edges(blk, step, [true; 4]).is_none());
	}
}

#[test]
fn rejects_without_writing() {
	let mut data = [99; 17 * 17];
	let edges = Edges::block(0, 1, [true; 4]);
	for (size, n) in [(4, 4), (8, 8), (16, 16), (0, 8)] {
		assert!(!api::predict(&mut data[..n * 17 + n], 17, size, 1, edges));
		assert!(!api::predict(&mut data, usize::MAX, size, 0, edges));
		assert!(!api::predict(&mut data, 17, size, 255, edges));
	}
	assert_eq!(data, [99; 17 * 17]);
}

/// The plane gradient, clipping and each chroma quadrant's DC value, with every
/// combination of available neighbours, including the top-left sample on its own.
#[test]
fn square_predictions() {
	crate::decode::mc::each_vectors(|_| {
		let mut rng = Rng::new(11);
		for n in [8, 16] {
			for bits in 0..8 {
				let edges = Edges::block(0, 1, [bits & 1 != 0, bits & 2 != 0, false, bits & 4 != 0]);
				for mode in 0..4 {
					for _ in 0..64 {
						let mut data: [u8; 17 * 17] = core::array::from_fn(|_| rng.next() as u8);
						let mut want = data;
						let chroma = n == 8;
						let size = if chroma { 0 } else { 16 };
						let vertical = mode == if chroma { 2 } else { 0 };
						let allowed = match mode {
							1 => edges.left,
							3 => edges.top && edges.left && edges.top_left,
							_ => !vertical || edges.top,
						};
						assert_eq!(api::predict(&mut data, 17, size, mode, edges), allowed);
						if allowed {
							let slope = |step: usize| {
								let sample = |i: usize| i32::from(want[i * step]);
								let gradient: i32 = (1..=n / 2)
									.map(|k| k as i32 * (sample(n / 2 + k) - sample(n / 2 - k)))
									.sum();
								(if chroma { 34 } else { 5 } * gradient + 32) >> 6
							};
							let (b, c) = (slope(1), slope(17));
							let centre = n as i32 / 2 - 1;
							let a = 16 * (i32::from(want[n]) + i32::from(want[17 * n])) + 16;
							for y in 0..n {
								for x in 0..n {
									let sample = if vertical {
										want[x + 1]
									} else if mode == 1 {
										want[17 * (y + 1)]
									} else if mode == 3 {
										let value = a + b * (x as i32 - centre) + c * (y as i32 - centre);
										(value >> 5).clamp(0, 255) as u8
									} else {
										let len = if chroma { 4 } else { 16 };
										let mut sum = 0u32;
										let mut count = 0;
										if edges.top && !(chroma && edges.left && x < 4 && y >= 4) {
											for i in 1..=len {
												sum += u32::from(want[x / len * len + i]);
											}
											count += len as u32;
										}
										if edges.left && !(chroma && edges.top && x >= 4 && y < 4) {
											for i in 1..=len {
												sum += u32::from(want[(y / len * len + i) * 17]);
											}
											count += len as u32;
										}
										(sum + count / 2).checked_div(count).unwrap_or(128) as u8
									};
									want[(y + 1) * 17 + x + 1] = sample;
								}
							}
						}
						assert_eq!(data, want, "{n}, mode {mode}, {edges:?}");
					}
				}
			}
		}
	});
}
