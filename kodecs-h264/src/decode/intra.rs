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
#[cfg(feature = "encode")]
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
	pred_nxn::<4, 16>(plane, x, y, mode, edges)
}

/// Predicts the 8x8 luma block at (`x`, `y`) with `Intra8x8PredMode` `mode` (8.3.2.2).
pub fn pred8x8(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	pred_nxn::<8, 32>(plane, x, y, mode, edges)
}

/// Intra 4x4 and 8x8 use the same directional predictions, with filtered references for 8x8.
///
/// Every directional mode reads samples a fixed step apart along the neighbours, so with those in
/// one line, from the bottom of the left edge around the corner to the end of the top one, a mode's
/// rows are windows of that line's averages of two or three. `L` lanes hold them all.
fn pred_nxn<const N: usize, const L: usize>(
	plane: &mut Plane,
	x: usize,
	y: usize,
	mode: u8,
	edges: Edges,
) -> Result<(), Error> {
	let needs = match mode {
		0 | 3 | 7 => edges.top,
		1 | 8 => edges.left,
		2 => true,
		_ => edges.top && edges.left && edges.top_left,
	};
	if !needs {
		return Err(Error::Range);
	}

	let stride = plane.stride;
	let start = at(plane, x as isize, y as isize);
	// The padding holds every neighbour, available or not.
	let mut line = Line::<N, L>::new(
		&plane.data[start - stride - 1..][..2 * N + 1],
		std::array::from_fn(|j| plane.data[start + j * stride - 1]),
		edges.top_right,
	);
	if N == 8 {
		line.filter(edges);
	}

	let mut set = |py: usize, row: &[u8]| {
		plane.data[start + py * stride..][..N].copy_from_slice(&row[..N]);
	};
	match mode {
		0 => (0..N).for_each(|py| set(py, line.top())),
		1 => (0..N).for_each(|py| set(py, &[line.left(py); N])),
		2 => {
			let (n, shift) = (N as u32, N.trailing_zeros());
			let top: u32 = line.top()[..N].iter().map(|&s| u32::from(s)).sum();
			let left: u32 = (0..N).map(|j| u32::from(line.left(j))).sum();
			let dc = match (edges.top, edges.left) {
				(true, true) => (top + left + n) >> (shift + 1),
				(true, false) => (top + n / 2) >> shift,
				(false, true) => (left + n / 2) >> shift,
				(false, false) => 128,
			};
			(0..N).for_each(|py| set(py, &[dc as u8; N]));
		}
		_ => {
			let (two, three) = line.averages();
			// The corner's place in `three`, whose window centres on it, and in `two`, which
			// averages it with the first sample of the top edge.
			let c = N;
			match mode {
				// Diagonal down-left, then down-right.
				3 => (0..N).for_each(|py| set(py, &three[c + 2 + py..])),
				4 => (0..N).for_each(|py| set(py, &three[c - py..])),
				5 => {
					// Each pair of rows moves right by a sample, uncovering the left edge's every second.
					let (mut even, mut odd) = ([0; L], [0; L]);
					let first = N / 2 - 1;
					for i in 0..first {
						even[first - 1 - i] = three[c - 1 - 2 * i];
						odd[first - 1 - i] = three[c - 2 - 2 * i];
					}
					even[first..first + N].copy_from_slice(&two[c + 1..][..N]);
					odd[first..first + N].copy_from_slice(&three[c..][..N]);
					for py in 0..N {
						set(py, &if py % 2 == 0 { &even } else { &odd }[first - py / 2..]);
					}
				}
				6 => {
					let mut row = [0; L];
					for i in 0..N {
						row[2 * i] = two[i + 1];
						row[2 * i + 1] = three[i + 1];
					}
					row[2 * N..3 * N - 2].copy_from_slice(&three[c + 1..][..N - 2]);
					(0..N).for_each(|py| set(py, &row[2 * (N - 1 - py)..]));
				}
				7 => {
					for py in 0..N {
						let row = if py % 2 == 0 { &two[c + 2..] } else { &three[c + 2..] };
						set(py, &row[py / 2..]);
					}
				}
				_ => {
					let mut row = [line.left(N - 1); L];
					for i in 0..N - 1 {
						row[2 * i] = two[c - 1 - i];
						row[2 * i + 1] = three[c - 2 - i];
					}
					(0..N).for_each(|py| set(py, &row[2 * py..]));
				}
			}
		}
	}
	Ok(())
}

/// A block's neighbours in one line, from the bottom of its left edge, around the corner, to the end
/// of its top one, each end repeated once.
struct Line<const N: usize, const L: usize>([u8; 34]);

impl<const N: usize, const L: usize> Line<N, L> {
	/// The corner's place, right after the left edge's first sample and before the top's.
	const CORNER: usize = N + 1;
	/// The place of the top edge's last sample.
	const LAST: usize = 3 * N + 1;

	/// `above` starts at the corner, and without `top_right` only the block's own columns count.
	fn new(above: &[u8], left: [u8; N], top_right: bool) -> Self {
		let mut line = [0; 34];
		for (j, &sample) in left.iter().enumerate() {
			line[N - j] = sample;
		}
		line[0] = left[N - 1];
		line[Self::CORNER..=Self::LAST].copy_from_slice(&above[..2 * N + 1]);
		if !top_right {
			line[Self::CORNER + N + 1..=Self::LAST].fill(above[N]);
		}
		line[Self::LAST + 1] = line[Self::LAST];
		Self(line)
	}

	/// The top edge, then the samples right of it.
	fn top(&self) -> &[u8] {
		&self.0[Self::CORNER + 1..]
	}

	/// The left edge's sample `j`, from the top.
	fn left(&self, j: usize) -> u8 {
		self.0[N - j]
	}

	/// Filters the references of an 8x8 block (8.3.2.2.1). An unavailable corner repeats the first
	/// sample of each edge beside it. Only modes that need both edges read the corner's own sum.
	fn filter(&mut self, edges: Edges) {
		let line = self.0;
		let (_, three) = self.averages();
		self.0[1..=L].copy_from_slice(&three);
		let corner = Self::CORNER;
		if !edges.top_left {
			self.0[corner - 1] = filter3(line[corner - 1], line[corner - 1], line[corner - 2]);
			self.0[corner + 1] = filter3(line[corner + 1], line[corner + 1], line[corner + 2]);
		}
		self.0[0] = self.0[1];
		self.0[Self::LAST + 1] = self.0[Self::LAST];
	}

	/// The rounded averages of each sample and the next, and of each three, weighted [1, 2, 1].
	fn averages(&self) -> ([u8; L], [u8; L]) {
		let from = |i: usize| -> &[u8; L] { self.0[i..].first_chunk().expect("L is at most 32") };
		let (a, b, c) = (from(0), from(1), from(2));
		let (mut two, mut three) = ([0; L], [0; L]);
		for i in 0..L {
			two[i] = ((u16::from(a[i]) + u16::from(b[i]) + 1) >> 1) as u8;
			three[i] = filter3(a[i], b[i], c[i]);
		}
		(two, three)
	}
}

/// A [1, 2, 1] filter, rounded.
fn filter3(a: u8, b: u8, c: u8) -> u8 {
	((u16::from(a) + 2 * u16::from(b) + u16::from(c) + 2) >> 2) as u8
}

/// Predicts an `N` by `N` block (16 for luma, 8 for chroma) at (`x`, `y`) with a DC,
/// horizontal, vertical, or plane mode, as `Intra16x16PredMode` numbers them (8.3.3); chroma
/// DC goes through [`pred_chroma`].
fn pred_square<const N: usize>(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	let needs = match mode {
		0 => edges.top,
		1 => edges.left,
		2 => true,
		_ => edges.top && edges.left && edges.top_left,
	};
	if !needs {
		return Err(Error::Range);
	}
	let stride = plane.stride;
	let start = at(plane, x as isize, y as isize);
	let top: [u8; N] = plane.data[start - stride..][..N].try_into().expect("N samples");
	let left: [u8; N] = std::array::from_fn(|j| plane.data[start + j * stride - 1]);
	let corner = plane.data[start - stride - 1];
	let mut set = |py: usize, row: [u8; N]| {
		plane.data[start + py * stride..][..N].copy_from_slice(&row);
	};
	match mode {
		0 => (0..N).for_each(|py| set(py, top)),
		1 => (0..N).for_each(|py| set(py, [left[py]; N])),
		2 => {
			let (n, shift) = (N as u32, N.trailing_zeros());
			let sum = |edge: [u8; N]| edge.iter().map(|&s| u32::from(s)).sum::<u32>();
			let v = match (edges.top, edges.left) {
				(true, true) => (sum(top) + sum(left) + n) >> (shift + 1),
				(false, true) => (sum(left) + n / 2) >> shift,
				(true, false) => (sum(top) + n / 2) >> shift,
				(false, false) => 128,
			};
			(0..N).for_each(|py| set(py, [v as u8; N]));
		}
		_ => {
			// Plane (8-138 to 8-145): H and V from the edges' gradients about their centres.
			let gradient = |edge: &[u8; N]| -> i32 {
				let sample = |i: usize| i32::from(if i == 0 { corner } else { edge[i - 1] });
				(1..=N / 2)
					.map(|k| k as i32 * (sample(N / 2 + k) - sample(N / 2 - k)))
					.sum()
			};
			let scale = if N == 16 { 5 } else { 34 };
			let b = (scale * gradient(&top) + 32) >> 6;
			let c = (scale * gradient(&left) + 32) >> 6;
			let centre = N as i32 / 2 - 1;
			let a = 16 * (i32::from(left[N - 1]) + i32::from(top[N - 1])) + 16 - (b + c) * centre;
			for py in 0..N {
				let from = a + c * py as i32;
				set(
					py,
					std::array::from_fn(|px| ((from + b * px as i32) >> 5).clamp(0, 255) as u8),
				);
			}
		}
	}
	Ok(())
}

/// Predicts the 16x16 luma block at (`x`, `y`) with `Intra16x16PredMode` `mode` (8.3.3).
pub fn pred16x16(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	pred_square::<16>(plane, x, y, mode, edges)
}

/// Predicts the 8x8 chroma block at (`x`, `y`) with `intra_chroma_pred_mode` `mode` (8.3.4).
pub fn pred_chroma(plane: &mut Plane, x: usize, y: usize, mode: u8, edges: Edges) -> Result<(), Error> {
	match mode {
		// Horizontal, vertical, and plane are 16x16's 1, 0, and 3.
		1 => pred_square::<8>(plane, x, y, 1, edges),
		2 => pred_square::<8>(plane, x, y, 0, edges),
		3 => pred_square::<8>(plane, x, y, 3, edges),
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

#[cfg(test)]
mod test;
