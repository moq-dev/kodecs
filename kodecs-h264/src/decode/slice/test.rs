use std::panic::{RefUnwindSafe, UnwindSafe};

use super::*;
use crate::api::{Weights, Write, blend, compensate_block, weigh_block};
use crate::decode::mc::{self, Block, PAD, Plane};
use crate::rng::Rng;

/// A decoder that a panic interrupted can only be used again by a caller who says so, but shared
/// references to one stay fine: the generated handles in it hide no interior mutability.
#[test]
fn unwind_safety() {
	fn check<T: UnwindSafe + RefUnwindSafe>() {}
	check::<Cursor>();
	check::<crate::Decoder>();
}

/// A padded plane of random samples.
fn noise(rng: &mut Rng, width: usize, height: usize) -> Plane {
	let mut plane = Plane::allocate(width, height).unwrap();
	for y in 0..height {
		for x in 0..width {
			plane.data[(y + PAD) * plane.stride + x + PAD] = rng.next() as u8;
		}
	}
	plane.extend();
	plane
}

/// 4:2:0 chroma sample interpolation (8.4.2.2.2): the `w` by `h` block at (`x`, `y`) from
/// `src`, displaced by the luma vector `mv`, in eighth chroma samples, into `dst` with rows
/// `stride` apart.
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
fn clipped_chroma(
	write: Write,
	dst: &mut [u8],
	stride: usize,
	src: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mv: [i32; 2],
) {
	let (fx, fy) = (mv[0] & 7, mv[1] & 7);
	let (ix, iy) = (x as i32 + (mv[0] >> 3), y as i32 + (mv[1] >> 3));
	let (maxx, maxy) = (src.width as i32 - 1, src.height as i32 - 1);
	let sample = |sx: i32, sy: i32| -> i32 {
		let (sx, sy) = (sx.clamp(0, maxx) as usize, sy.clamp(0, maxy) as usize);
		src.data[(sy + PAD) * src.stride + sx + PAD].into()
	};
	for by in 0..h {
		for bx in 0..w {
			let (sx, sy) = (ix + bx as i32, iy + by as i32);
			let v = (8 - fx) * (8 - fy) * sample(sx, sy)
				+ fx * (8 - fy) * sample(sx + 1, sy)
				+ (8 - fx) * fy * sample(sx, sy + 1)
				+ fx * fy * sample(sx + 1, sy + 1);
			let v = ((v + 32) >> 6) as u8;
			let dst = &mut dst[by * stride + bx];
			*dst = match write {
				Write::Put => v,
				Write::Average => ((u16::from(*dst) + u16::from(v) + 1) >> 1) as u8,
			};
		}
	}
}

/// The decoder's prediction of a block matches the scalar luma of [`mc::interpolate`] and the clipped
/// chroma equations, over vectors inside, across, and far past the padding.
#[test]
fn compensation_matches_equations() {
	mc::each_vectors(|vectors| {
		let mut rng = Rng::new(21);
		for _ in 0..5_000 {
			let grid = (1 + rng.below(3) as usize, 1 + rng.below(3) as usize);
			let (width, height) = (16 * grid.0, 16 * grid.1);
			let luma = noise(&mut rng, width, height);
			let chroma = [(); 2].map(|()| noise(&mut rng, width / 2, height / 2));
			let [w, h] = [(); 2].map(|()| [4, 8, 16][rng.below(3) as usize]);
			let x = 4 * rng.below(((width - w) / 4 + 1) as u64) as usize;
			let y = 4 * rng.below(((height - h) / 4 + 1) as u64) as usize;
			let reach = [4 * (PAD as i32 + 60), 1 << 15][usize::from(rng.below(8) == 0)];
			let mv = [0; 2].map(|_| (rng.below(2 * reach as u64) as i32 - reach) as i16);
			let wide = mv.map(i32::from);
			let before: [[u8; 256]; 3] = std::array::from_fn(|_| std::array::from_fn(|_| rng.next() as u8));
			for write in [Write::Put, Write::Average] {
				let mut want = before;
				let block = Block { x, y, w, h };
				// It says whether the block's footprint is inside the padding.
				let _ = mc::interpolate(&Kernels::Scalar, write, &mut want[0], 16, &luma, block, wide);
				for (want, plane) in want[1..].iter_mut().zip(&chroma) {
					clipped_chroma(write, want, 16, plane, x / 2, y / 2, w / 2, h / 2, wide);
				}
				for scalar in [false, true] {
					let mut got = before;
					let [to_y, to_cb, to_cr] = &mut got;
					let of = Reference {
						present: true,
						y: &luma.data,
						cb: &chroma[0].data,
						cr: &chroma[1].data,
						id: 1,
						poc: 0,
						long_term: false,
					};
					assert!(compensate_block(
						scalar,
						write,
						to_y,
						to_cb,
						to_cr,
						[16; 2],
						of,
						grid,
						(x, y),
						(w, h),
						mv
					));
					assert!(
						got == want,
						"{vectors:?}, scalar {scalar}, {write:?}, {w}x{h} at ({x}, {y}) of {grid:?}, mv {mv:?}"
					);
				}
			}
		}
	});
}

/// Weighted samples match 8-218 to 8-220 worked in 32 bits, for every weight a slice may carry: the
/// extremes against each other at every sample, and the rest at random.
#[test]
fn weighted_samples_match_the_equations() {
	mc::each_vectors(weighted_samples);
}

fn weighted_samples(vectors: mc::Vectors) {
	let mut rng = Rng::new(9);
	for round in 0..40_000 {
		let extreme = round % 2 == 0;
		let log_wd = rng.below(8) as u32;
		let mut pick = |low: i32, high: i32| match rng.below(3) {
			0 if extreme => low,
			1 if extreme => high,
			_ => low + rng.below((high - low + 1) as u64) as i32,
		};
		// An explicit weight, or the default of an entry without one, or an implicit weight.
		let max = if log_wd == 7 { 128 } else { 127 };
		let (mut w, o) = ([pick(-128, max), pick(-128, max)], [pick(-128, 127), pick(-128, 127)]);
		if round % 8 == 1 {
			w = [pick(-64, 128), 0];
			w[1] = 64 - w[0];
		}
		let by = Weights {
			log_wd: log_wd as u8,
			w0: w[0] as i16,
			w1: w[1] as i16,
			o0: o[0] as i16,
			o1: o[1] as i16,
		};
		let samples = [0; 2].map(|_| [0; 16].map(|_: u8| pick(0, 255) as u8));
		let [p, q] = samples.map(|v| v.map(i32::from));
		// An implicit weight past what a slice header carries only ever blends.
		for l in (0..2).filter(|&l| (-128..=max).contains(&w[l])) {
			let mut got = samples[l];
			assert!(weigh_block(&mut got, 16, (16, 1), by, l));
			let want = [p, q][l].map(|v| {
				let scaled = if log_wd >= 1 {
					(v * w[l] + (1 << (log_wd - 1))) >> log_wd
				} else {
					v * w[l]
				};
				(scaled + o[l]).clamp(0, 255) as u8
			});
			assert_eq!(got, want, "{vectors:?}, {by:?}, list {l}, {samples:?}");
		}
		let limit = if log_wd == 7 { 127 } else { 128 };
		if (-128..=limit).contains(&(w[0] + w[1])) {
			let want: [u8; 16] = std::array::from_fn(|i| {
				let sum = p[i] * w[0] + q[i] * w[1] + (1 << log_wd);
				((sum >> (log_wd + 1)) + ((o[0] + o[1] + 1) >> 1)).clamp(0, 255) as u8
			});
			for width in [16, 8, 4, 2] {
				let mut got = samples[0];
				assert!(blend(&mut got, &samples[1], blended(16, width, 1), by));
				assert_eq!(got[..width], want[..width], "{vectors:?}, {by:?}, {samples:?}");
				assert_eq!(got[width..], samples[0][width..], "{vectors:?}, {width} samples");
			}
		}
	}
}

/// A block of two predictions, with rows `stride` apart in the first and 16 in the second.
fn blended(stride: usize, width: usize, height: usize) -> api::Block {
	api::Block {
		dst_stride: stride,
		src_stride: 16,
		at: 0,
		width,
		height,
	}
}

/// Every width and height of weighted block reads and writes its own rows alone, at any stride, and
/// blocks or weights that a kernel refuses leave the first prediction as it was.
#[test]
fn weighted_blocks_keep_to_their_rows() {
	mc::each_vectors(|vectors| {
		let mut rng = Rng::new(11);
		let by = Weights {
			log_wd: 5,
			w0: -20,
			w1: 84,
			o0: 3,
			o1: -90,
		};
		for (width, height) in [16, 8, 4, 2].into_iter().flat_map(|w| (1..=16).map(move |h| (w, h))) {
			let stride = width + rng.below(9) as usize;
			let first: Vec<u8> = (0..(height - 1) * stride + width).map(|_| rng.next() as u8).collect();
			let second: Vec<u8> = (0..(height - 1) * 16 + width).map(|_| rng.next() as u8).collect();
			let block = blended(stride, width, height);
			let [mut want, mut got] = [(); 2].map(|()| first.clone());
			for (row, other) in want.chunks_mut(stride).zip(second.chunks(16)) {
				assert!(blend(&mut row[..width], &other[..width], blended(width, width, 1), by));
			}
			assert!(blend(&mut got, &second, block, by));
			assert_eq!(got, want, "{vectors:?}, {width}x{height}, {stride} apart");

			// One list alone: a row at a time is the same, and what lies between rows stays.
			let mut alone = first.clone();
			assert!(weigh_block(&mut alone, stride, (width, height), by, 1));
			let mut rows = first.clone();
			for row in rows.chunks_mut(stride) {
				assert!(weigh_block(&mut row[..width], width, (width, 1), by, 1));
			}
			assert_eq!(alone, rows, "{vectors:?}, {width}x{height}, {stride} apart");
			let end = alone.len() - 1;
			assert!(!weigh_block(&mut alone[..end], stride, (width, height), by, 1));
			assert_eq!(alone, rows, "a refused block");

			let end = second.len() - 1;
			assert!(!blend(&mut got, &second[..end], block, by));
			let end = got.len() - 1;
			assert!(!blend(&mut got[..end], &second, block, by));
			for (w0, w1, o0, log_wd) in [
				(-129, 0, 0, 5),
				(0, 129, 0, 5),
				(65, 64, 0, 5),
				(1, 1, 128, 5),
				(1, 1, 0, 8),
			] {
				let weights = Weights {
					log_wd,
					w0,
					w1,
					o0,
					o1: 0,
				};
				assert!(!blend(&mut got, &second, block, weights));
			}
			assert_eq!(got, want, "a refused block");
		}
	});
}
