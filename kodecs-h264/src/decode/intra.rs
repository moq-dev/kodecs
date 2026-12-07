//! Intra prediction (8.3.1.2, 8.3.2.2, 8.3.3, 8.3.4) for 8-bit 4:2:0, straight into the picture.

use super::macroblock::raster;
use super::mc::{PAD, Plane};
use super::slice::blk_index;
use crate::syntax::Error;

/// Which neighbouring samples a block may predict from.
#[derive(Debug, Clone, Copy)]
pub struct Edges {
	/// The column left of the block.
	pub left: bool,
	/// The row above it.
	pub top: bool,
	/// The sample above and left of it.
	pub top_left: bool,
	/// The row above and right of it (for Intra 4x4 and 8x8).
	pub top_right: bool,
}

impl Edges {
	/// The edges of a luma block `step` 4x4 blocks wide, starting at `luma4x4BlkIdx` `blk`,
	/// given which neighbouring macroblocks A, B, C, and D intra prediction may read.
	pub fn block(blk: usize, step: usize, [a, b, c, d]: [bool; 4]) -> Self {
		let at = raster(blk);
		let (x, y) = (at % 4, at / 4);
		Self {
			left: x > 0 || a,
			top: y > 0 || b,
			top_left: match (x > 0, y > 0) {
				(true, true) => true,
				(false, true) => a,
				(true, false) => b,
				(false, false) => d,
			},
			top_right: match (y == 0, x + step == 4) {
				(true, true) => c,
				(true, false) => b,
				(false, true) => false,
				(false, false) => blk_index(x + step, y - 1) < blk,
			},
		}
	}
}

/// `predIntra4x4PredMode` (8.3.1.1) from the modes of the blocks left of and above the block:
/// `None` where that block is unavailable, `Some(None)` where it forces DC.
pub fn predicted4x4(a: Option<Option<u8>>, b: Option<Option<u8>>) -> u8 {
	match (a, b) {
		(Some(Some(a)), Some(Some(b))) => a.min(b),
		_ => 2,
	}
}

/// The index of sample (`x`, `y`) of `plane`, which may be one left of or above the picture
/// when the padding holds it.
fn at(plane: &Plane, x: isize, y: isize) -> usize {
	((y + PAD as isize) as usize) * plane.stride + (x + PAD as isize) as usize
}

/// Predicts the 4x4 luma block at (`x`, `y`) with `Intra4x4PredMode` `mode` (8.3.1.2), failing
/// when the mode needs samples `edges` lacks.
pub fn pred4x4(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	pred_nxn::<4>(plane, x, y, mode, edges)
}

/// Predicts the 8x8 luma block at (`x`, `y`) with `Intra8x8PredMode` `mode` (8.3.2.2).
pub fn pred8x8(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	pred_nxn::<8>(plane, x, y, mode, edges)
}

/// Intra 4x4 and 8x8 use the same directional predictions, with filtered references for 8x8.
fn pred_nxn<const N: usize>(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	let needs = match mode {
		0 | 3 | 7 => edges.top,
		1 | 8 => edges.left,
		2 => true,
		_ => edges.top && edges.left && edges.top_left,
	};
	if !needs {
		return Err(Error::Range);
	}

	let (x, y) = (x as isize, y as isize);
	let mut top = [0i32; 16];
	let mut left = [0i32; 8];
	if edges.top {
		let n = if edges.top_right { 2 * N } else { N };
		for (i, sample) in top[..n].iter_mut().enumerate() {
			*sample = plane.data[at(plane, x + i as isize, y - 1)].into();
		}
		let last = top[n - 1];
		top[n..2 * N].fill(last);
	}
	if edges.left {
		for (i, sample) in left[..N].iter_mut().enumerate() {
			*sample = plane.data[at(plane, x - 1, y + i as isize)].into();
		}
	}
	let mut corner = if edges.top_left {
		i32::from(plane.data[at(plane, x - 1, y - 1)])
	} else {
		0
	};

	if N == 8 {
		// Each filter reads the original references. An unavailable endpoint repeats the
		// adjacent sample on its edge (8.3.2.2.1).
		let top0 = top[0];
		let left0 = left[0];
		if edges.top {
			filter_refs(&mut top, if edges.top_left { corner } else { top0 });
		}
		if edges.left {
			filter_refs(&mut left, if edges.top_left { corner } else { left0 });
		}
		if edges.top_left {
			corner = filter3(
				if edges.top { top0 } else { corner },
				corner,
				if edges.left { left0 } else { corner },
			);
		}
	}

	let n = N as i32;
	let t = |i: i32| if i < 0 { corner } else { top[i.min(2 * n - 1) as usize] };
	let l = |i: i32| if i < 0 { corner } else { left[i.min(n - 1) as usize] };
	let dc = if mode == 2 {
		match (edges.top, edges.left) {
			(true, true) => (top[..N].iter().sum::<i32>() + left[..N].iter().sum::<i32>() + n) / (2 * n),
			(true, false) => (top[..N].iter().sum::<i32>() + n / 2) / n,
			(false, true) => (left[..N].iter().sum::<i32>() + n / 2) / n,
			(false, false) => 128,
		}
	} else {
		0
	};
	for py in 0..n {
		let row = at(plane, x, y + py as isize);
		for px in 0..n {
			let sample = match mode {
				0 => t(px),
				1 => l(py),
				2 => dc,
				3 => filter3(t(px + py), t(px + py + 1), t(px + py + 2)),
				4 if px > py => filter3(t(px - py - 2), t(px - py - 1), t(px - py)),
				4 if px < py => filter3(l(py - px - 2), l(py - px - 1), l(py - px)),
				4 => filter3(t(0), corner, l(0)),
				5 => down(px, py, t, l),
				6 => down(py, px, l, t),
				7 => along(px, py, t),
				_ => along(py, px, l),
			};
			plane.data[row + px as usize] = sample as u8;
		}
	}
	Ok(())
}

/// A [1, 2, 1] filter, rounded.
fn filter3(a: i32, b: i32, c: i32) -> i32 {
	(a + 2 * b + c + 2) >> 2
}

/// Filters one edge in place, retaining its last unfiltered sample while advancing.
fn filter_refs(edge: &mut [i32], mut prev: i32) {
	for i in 0..edge.len() {
		let cur = edge[i];
		edge[i] = filter3(prev, cur, edge.get(i + 1).copied().unwrap_or(cur));
		prev = cur;
	}
}

/// Vertical-right, or horizontal-down with the coordinates and edges transposed.
fn down(x: i32, y: i32, top: impl Fn(i32) -> i32, left: impl Fn(i32) -> i32) -> i32 {
	let z = 2 * x - y;
	let i = x - (y >> 1);
	match z {
		0.. if z % 2 == 0 => (top(i - 1) + top(i) + 1) >> 1,
		0.. => filter3(top(i - 2), top(i - 1), top(i)),
		-1 => filter3(left(0), top(-1), top(0)),
		_ => filter3(left(-z - 1), left(-z - 2), left(-z - 3)),
	}
}

/// Vertical-left, or horizontal-up with the coordinates and edges transposed.
fn along(x: i32, y: i32, edge: impl Fn(i32) -> i32) -> i32 {
	let i = x + (y >> 1);
	if y % 2 == 0 {
		(edge(i) + edge(i + 1) + 1) >> 1
	} else {
		filter3(edge(i), edge(i + 1), edge(i + 2))
	}
}

/// Predicts a `size` by `size` block (16 for luma, 8 for chroma) at (`x`, `y`) with a DC,
/// horizontal, vertical, or plane mode, as `Intra16x16PredMode` numbers them (8.3.3); chroma
/// DC goes through [`pred_chroma`].
fn pred_square(plane: &mut Plane, x: usize, y: usize, size: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	let (xi, yi) = (x as isize, y as isize);
	let needs = match mode {
		0 => edges.top,
		1 => edges.left,
		2 => true,
		_ => edges.top && edges.left && edges.top_left,
	};
	if !needs {
		return Err(Error::Range);
	}
	let t = |i: isize| -> i32 { plane.data[at(plane, xi + i, yi - 1)].into() };
	let l = |j: isize| -> i32 { plane.data[at(plane, xi - 1, yi + j)].into() };
	let n = size as isize;
	let mut pred = [0u8; 256];
	match mode {
		0 => {
			for py in 0..size {
				for px in 0..size {
					pred[py * size + px] = t(px as isize) as u8;
				}
			}
		}
		1 => {
			for py in 0..size {
				let v = l(py as isize) as u8;
				pred[py * size..py * size + size].fill(v);
			}
		}
		2 => {
			let shift = size.trailing_zeros();
			let top: i32 = (0..n).map(t).sum();
			let left: i32 = (0..n).map(l).sum();
			let v = match (edges.top, edges.left) {
				(true, true) => (top + left + size as i32) >> (shift + 1),
				(false, true) => (left + (size as i32 >> 1)) >> shift,
				(true, false) => (top + (size as i32 >> 1)) >> shift,
				(false, false) => 128,
			};
			pred[..size * size].fill(v as u8);
		}
		_ => {
			// Plane (8-138 to 8-145): H and V from the edges' gradients about their centres.
			let half = n / 2;
			let (mut h, mut v) = (0i32, 0i32);
			for k in 0..half {
				h += (k as i32 + 1) * (t(half + k) - t(half - 2 - k));
				v += (k as i32 + 1) * (l(half + k) - l(half - 2 - k));
			}
			let a = 16 * (l(n - 1) + t(n - 1));
			let (b, c) = if size == 16 {
				((5 * h + 32) >> 6, (5 * v + 32) >> 6)
			} else {
				((34 * h + 32) >> 6, (34 * v + 32) >> 6)
			};
			let centre = half as i32 - 1;
			for py in 0..size {
				for px in 0..size {
					let s = (a + b * (px as i32 - centre) + c * (py as i32 - centre) + 16) >> 5;
					pred[py * size + px] = s.clamp(0, 255) as u8;
				}
			}
		}
	}
	for py in 0..size {
		let row = at(plane, xi, yi + py as isize);
		plane.data[row..row + size].copy_from_slice(&pred[py * size..py * size + size]);
	}
	Ok(())
}

/// Predicts the 16x16 luma block at (`x`, `y`) with `Intra16x16PredMode` `mode` (8.3.3).
pub fn pred16x16(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	pred_square(plane, x, y, 16, mode, edges)
}

/// Predicts the 8x8 chroma block at (`x`, `y`) with `intra_chroma_pred_mode` `mode` (8.3.4).
pub fn pred_chroma(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	match mode {
		// Horizontal, vertical, and plane are 16x16's 1, 0, and 3.
		1 => pred_square(plane, x, y, 8, 1, edges),
		2 => pred_square(plane, x, y, 8, 0, edges),
		3 => pred_square(plane, x, y, 8, 3, edges),
		_ => {
			let (xi, yi) = (x as isize, y as isize);
			let t = |i: isize| -> i32 { plane.data[at(plane, xi + i, yi - 1)].into() };
			let l = |j: isize| -> i32 { plane.data[at(plane, xi - 1, yi + j)].into() };
			// Each 4x4 block's DC (8.3.4.1 to 8.3.4.3).
			let mut dc = [0i32; 4];
			for (blk, dc) in dc.iter_mut().enumerate() {
				let (bx, by) = (4 * (blk % 2) as isize, 4 * (blk / 2) as isize);
				let top: i32 = (bx..bx + 4).map(t).sum::<i32>() * i32::from(edges.top);
				let left: i32 = (by..by + 4).map(l).sum::<i32>() * i32::from(edges.left);
				// The top-right block prefers its top edge, the bottom-left its left edge.
				let prefer_top = bx > 0 && by == 0;
				let prefer_left = bx == 0 && by > 0;
				*dc = match (edges.top, edges.left) {
					(true, true) if prefer_top => (top + 2) >> 2,
					(true, true) if prefer_left => (left + 2) >> 2,
					(true, true) => (top + left + 4) >> 3,
					(true, false) => (top + 2) >> 2,
					(false, true) => (left + 2) >> 2,
					(false, false) => 128,
				};
			}
			for py in 0..8 {
				let row = at(plane, xi, yi + py as isize);
				for px in 0..8 {
					plane.data[row + px] = dc[(py / 4) * 2 + px / 4] as u8;
				}
			}
			Ok(())
		}
	}
}
