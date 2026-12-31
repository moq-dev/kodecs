//! Finds blocks that moved straight up, down, left, or right by more than a local search reaches, as
//! scrolled text does, whose neighbouring displacements mismatch too much to lead there.
//!
//! Two runs of 16 samples differ by at least the difference of their sums, so the sums of a block's
//! rows bound its SAD against a reference block from below (successive elimination, Li and Salari,
//! 1995). A reference block straight above or below has the same columns, so one pass over the
//! picture gives every such block's sums. Columns do the same for horizontal displacements. A scroll
//! leaves next to no difference, so if there is one, the least bound finds it, and only that
//! displacement needs its samples read.

use std::sync::OnceLock;

use super::kernels::{Block, Sums};
use crate::decode::mc::{PAD, Plane};

/// The furthest displacement tried, in samples.
pub const REACH: usize = 128;

/// Finds scrolls from one picture, whose sums the first search takes: a still frame needs none.
#[derive(Debug, Default)]
pub struct Scroll(OnceLock<Runs>);

impl Scroll {
	/// Forgets the picture, for searches from another.
	#[cfg(test)]
	pub fn reset(&mut self) {
		self.0.take();
	}

	/// The displacement within `plane`, the same picture's since the last [`reset`](Self::reset), that
	/// likeliest scrolled to the macroblock at `at`, and a bound its SAD against `src` can't be under.
	pub fn nearest(&self, plane: &Plane, src: Block<'_>, at: (usize, usize)) -> Option<(u32, [i32; 2])> {
		self.0.get_or_init(|| Runs::new(plane)).nearest(src, at)
	}
}

/// The sums of a picture's 16-sample runs along its macroblock columns and rows.
#[derive(Debug)]
struct Runs {
	/// By macroblock column, each row's sum of the column's 16 samples.
	rows: Vec<u16>,
	/// By macroblock row, each column's sum of the row's 16 samples.
	columns: Vec<u16>,
	width: usize,
	height: usize,
}

impl Runs {
	/// Takes the sums of `plane`, of whole macroblocks.
	fn new(plane: &Plane) -> Self {
		let (width, height) = (plane.width, plane.height);
		let mut rows = vec![0; width / 16 * height];
		let mut columns = vec![0; width * (height / 16)];
		for y in 0..height {
			let row = &plane.data[(y + PAD) * plane.stride + PAD..][..width];
			for (sum, &sample) in columns[y / 16 * width..][..width].iter_mut().zip(row) {
				*sum += u16::from(sample);
			}
			for (run, sums) in row.as_chunks::<16>().0.iter().zip(rows.chunks_exact_mut(height)) {
				sums[y] = run.iter().map(|&sample| u16::from(sample)).sum();
			}
		}
		Self {
			rows,
			columns,
			width,
			height,
		}
	}

	/// The displacement [`bounds`](Self::bounds) finds with the least bound, the nearest of equal ones by
	/// its order, and that bound.
	fn nearest(&self, src: Block<'_>, at: (usize, usize)) -> Option<(u32, [i32; 2])> {
		let mut best = None;
		self.bounds(src, at, |mv, bound| {
			if best.is_none_or(|(least, _)| bound < least) {
				best = Some((bound, mv));
			}
		});
		best
	}

	/// Calls `each` with every displacement of up to [`REACH`] samples along one axis that keeps the
	/// macroblock at (`x`, `y`) inside the picture, and a bound its SAD against `src` can't be under,
	/// from the nearest [`LANES`] displacements to the furthest.
	fn bounds(&self, src: Block<'_>, (x, y): (usize, usize), mut each: impl FnMut([i32; 2], u32)) {
		let (rows, columns) = src.sums();
		let vertical = &self.rows[x / 16 * self.height..][..self.height];
		let horizontal = &self.columns[y / 16 * self.width..][..self.width];
		for distance in (0..REACH).step_by(LANES) {
			for (axis, sums, line, at) in [(1, &rows, vertical, y), (0, &columns, horizontal, x)] {
				// The runs this far before the macroblock, then after it.
				for first in [at.checked_sub(distance + LANES), Some(at + distance + 1)]
					.into_iter()
					.flatten()
				{
					let Some(runs) = line.get(first..first + LANES + 15) else {
						continue;
					};
					for (lane, bound) in lanes(sums, runs.try_into().expect("the runs")).into_iter().enumerate() {
						let mut mv = [0; 2];
						mv[axis] = (first + lane) as i32 - at as i32;
						each(mv, bound.into());
					}
				}
			}
		}
	}
}

/// How many displacements one pass bounds.
const LANES: usize = 16;

/// The sum of absolute differences of `sums` and each of the [`LANES`] runs of 16 in `line`. The most
/// a run's sum of 16 samples differs is 4080, so 16 of them fit a word.
fn lanes(sums: &Sums, line: &[u16; LANES + 15]) -> [u16; LANES] {
	let mut out = [0; LANES];
	for (i, &sum) in sums.iter().enumerate() {
		let line: &[u16; LANES] = line[i..i + LANES].try_into().expect("a run a lane");
		for (out, &other) in out.iter_mut().zip(line) {
			*out += sum.abs_diff(other);
		}
	}
	out
}

#[cfg(test)]
mod test;
