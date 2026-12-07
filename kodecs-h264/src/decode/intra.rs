//! Intra prediction (8.3.1.2, 8.3.3, 8.3.4) for 8-bit 4:2:0, straight into the picture.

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
	/// The row above and right of it (4x4 blocks only).
	pub top_right: bool,
}

impl Edges {
	/// The edges of 4x4 luma block `blk` (`luma4x4BlkIdx`) of a macroblock whose neighbours A,
	/// B, C, and D (6.4.9) intra prediction may read (8.3.1.2).
	pub fn block4x4(blk: usize, a: bool, b: bool, c: bool, d: bool) -> Self {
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
			top_right: match (y, x) {
				(0, 3) => c,
				(0, _) => b,
				(_, 3) => false,
				_ => blk_index(x + 1, y - 1) < blk,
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
	let (x, y) = (x as isize, y as isize);
	// p[-1, -1] at 0, then p[0..8, -1]; p[-1, -1] at 0, then p[-1, 0..4].
	let mut top = [0i32; 9];
	let mut left = [0i32; 5];
	if edges.top {
		for i in 0..4 {
			top[1 + i] = plane.data[at(plane, x + i as isize, y - 1)].into();
		}
		for i in 4..8 {
			top[1 + i] = if edges.top_right {
				plane.data[at(plane, x + i as isize, y - 1)].into()
			} else {
				top[4]
			};
		}
	}
	if edges.left {
		for i in 0..4 {
			left[1 + i] = plane.data[at(plane, x - 1, y + i as isize)].into();
		}
	}
	if edges.top_left {
		top[0] = plane.data[at(plane, x - 1, y - 1)].into();
		left[0] = top[0];
	}
	// p[i, -1] for i in -1..8 and p[-1, j] for j in -1..4.
	let t = |i: i32| top[(i + 1) as usize];
	let l = |j: i32| left[(j + 1) as usize];

	let needs = match mode {
		0 | 3 | 7 => edges.top,
		1 | 8 => edges.left,
		2 => true,
		_ => edges.top && edges.left && edges.top_left,
	};
	if !needs {
		return Err(Error::Range);
	}
	let mut pred = [0i32; 16];
	for py in 0..4i32 {
		for px in 0..4i32 {
			pred[(4 * py + px) as usize] = match mode {
				0 => t(px),
				1 => l(py),
				2 => match (edges.top, edges.left) {
					(true, true) => (t(0) + t(1) + t(2) + t(3) + l(0) + l(1) + l(2) + l(3) + 4) >> 3,
					(false, true) => (l(0) + l(1) + l(2) + l(3) + 2) >> 2,
					(true, false) => (t(0) + t(1) + t(2) + t(3) + 2) >> 2,
					(false, false) => 128,
				},
				3 => {
					if px == 3 && py == 3 {
						(t(6) + 3 * t(7) + 2) >> 2
					} else {
						(t(px + py) + 2 * t(px + py + 1) + t(px + py + 2) + 2) >> 2
					}
				}
				4 => {
					if px > py {
						(t(px - py - 2) + 2 * t(px - py - 1) + t(px - py) + 2) >> 2
					} else if px < py {
						(l(py - px - 2) + 2 * l(py - px - 1) + l(py - px) + 2) >> 2
					} else {
						(t(0) + 2 * t(-1) + l(0) + 2) >> 2
					}
				}
				5 => {
					let z = 2 * px - py;
					match z {
						0 | 2 | 4 | 6 => (t(px - (py >> 1) - 1) + t(px - (py >> 1)) + 1) >> 1,
						1 | 3 | 5 => (t(px - (py >> 1) - 2) + 2 * t(px - (py >> 1) - 1) + t(px - (py >> 1)) + 2) >> 2,
						-1 => (l(0) + 2 * l(-1) + t(0) + 2) >> 2,
						_ => (l(py - 1) + 2 * l(py - 2) + l(py - 3) + 2) >> 2,
					}
				}
				6 => {
					let z = 2 * py - px;
					match z {
						0 | 2 | 4 | 6 => (l(py - (px >> 1) - 1) + l(py - (px >> 1)) + 1) >> 1,
						1 | 3 | 5 => (l(py - (px >> 1) - 2) + 2 * l(py - (px >> 1) - 1) + l(py - (px >> 1)) + 2) >> 2,
						-1 => (l(0) + 2 * l(-1) + t(0) + 2) >> 2,
						_ => (t(px - 1) + 2 * t(px - 2) + t(px - 3) + 2) >> 2,
					}
				}
				7 => {
					let i = px + (py >> 1);
					if py % 2 == 0 {
						(t(i) + t(i + 1) + 1) >> 1
					} else {
						(t(i) + 2 * t(i + 1) + t(i + 2) + 2) >> 2
					}
				}
				_ => {
					let z = px + 2 * py;
					let j = py + (px >> 1);
					match z {
						0 | 2 | 4 => (l(j) + l(j + 1) + 1) >> 1,
						1 | 3 => (l(j) + 2 * l(j + 1) + l(j + 2) + 2) >> 2,
						5 => (l(2) + 3 * l(3) + 2) >> 2,
						_ => l(3),
					}
				}
			};
		}
	}
	for py in 0..4 {
		let row = at(plane, x, y + py as isize);
		for px in 0..4 {
			plane.data[row + px] = pred[4 * py + px] as u8;
		}
	}
	Ok(())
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
