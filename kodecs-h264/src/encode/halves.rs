//! The reference picture's half samples, interpolated once for every vector the motion search tries.
//!
//! A quarter sample is a whole or half sample, or the average of two (8.4.2.2.1), so with these a
//! prediction is a block already in memory, or one average, where [`mc::predict`] filters each block
//! again for every vector that reaches it.

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use super::kernels::Block;
use crate::decode::mc::{self, PAD, Plane};
use crate::syntax::Error;

/// How many of a padded plane's rows a [`Band`] starts blocks on.
const BAND: usize = 64;

/// The rows a band holds, so that a block of 16 starting on its last one lies in it whole.
const ROWS: usize = BAND + 15;

/// The samples before and after a whole one that the filters of its half samples read.
const BEFORE: usize = 2;
const AFTER: usize = 3;

/// The half samples of one picture's luma. The first search to need a [`Band`] of them interpolates it,
/// unless too few are likely to for it to pay, or threads [share](Self::fill) them out beforehand.
#[derive(Debug)]
pub struct Halves {
	bands: Vec<Band>,
	/// The next band for [`fill`](Self::fill) to interpolate.
	#[cfg(not(target_arch = "wasm32"))]
	next: AtomicUsize,
	/// Reusable six-row intermediate sum buffers shared by threads interpolating bands.
	sums: Mutex<Vec<Vec<i16>>>,
	/// The decoder's interpolation kernels.
	mc: mc::Kernels,
}

/// The half samples right of each of a padded plane's rows, below it, and between, each a row as long.
#[derive(Debug, Default)]
struct Band {
	/// Whether to interpolate it rather than each block.
	wanted: bool,
	samples: OnceLock<Vec<u8>>,
	/// The last picture's, for the next one's to reuse.
	spare: Mutex<Vec<u8>>,
}

impl Halves {
	/// Those of pictures of `plane`'s size.
	pub fn new(plane: &Plane) -> Self {
		let bands = (plane.height + 2 * PAD).div_ceil(BAND);
		Self {
			bands: std::iter::repeat_with(Band::default).take(bands).collect(),
			#[cfg(not(target_arch = "wasm32"))]
			next: AtomicUsize::new(0),
			sums: Mutex::new(Vec::new()),
			mc: mc::Kernels::Simd,
		}
	}

	/// Forgets the picture, for searches from another, where `fractional` is how many macroblocks of each
	/// of its rows of `width` had a vector between whole samples.
	///
	/// The next picture's searches filter some nine blocks around each such vector. By measurement a band
	/// pays where one macroblock in sixteen has one. Few on a screen do.
	pub fn reset(&mut self, fractional: &[usize], width: usize) {
		#[cfg(not(target_arch = "wasm32"))]
		{
			*self.next.get_mut() = 0;
		}
		for (index, band) in self.bands.iter_mut().enumerate() {
			if let Some(samples) = band.samples.take() {
				*band.spare.get_mut().unwrap_or_else(PoisonError::into_inner) = samples;
			}
			let rows = fractional.iter().enumerate();
			let fractional: usize = rows
				.filter(|(y, _)| (PAD + 16 * y) / BAND == index)
				.map(|(_, fractional)| fractional)
				.sum();
			band.wanted = 16 * fractional >= BAND / 16 * width;
		}
	}

	/// Interpolates the bands worth it that no thread has yet, sharing them with the others that call this.
	/// A search that finds its band missing holds up every row below its own instead.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn fill(&self, plane: &Plane, stop: &AtomicBool) -> Result<(), Error> {
		while !stop.load(Ordering::Relaxed) && self.next.load(Ordering::Relaxed) < self.bands.len() {
			let index = self.next.fetch_add(1, Ordering::Relaxed);
			match self.bands.get(index) {
				Some(band) if band.wanted => {
					if let Err(err) = self.try_samples(plane, index) {
						self.next.store(0, Ordering::Relaxed);
						return Err(err);
					}
				}
				Some(_) => {}
				None => return Ok(()),
			}
		}
		Ok(())
	}

	/// The `w` by `h` block at (`x`, `y`) displaced by `mv`, in quarter samples, as [`mc::predict`] gives
	/// it from `plane`, the same picture's since the last [`reset`](Self::reset). It is in `scratch`, rows
	/// 16 apart, unless the picture already holds it.
	pub fn block<'a>(
		&'a self,
		plane: &'a Plane,
		(x, y): (usize, usize),
		(w, h): (usize, usize),
		mv: [i32; 2],
		scratch: &'a mut [u8; 256],
	) -> Block<'a> {
		match self.ends(plane, (x, y), (w, h), mv) {
			Some((a, None)) => return a,
			Some((a, Some(b))) => average(
				a,
				b,
				w,
				scratch.as_chunks_mut::<16>().0[..h].iter_mut().map(|row| &mut row[..]),
			),
			None => mc::predict(&self.mc, scratch, 16, plane, x, y, w, h, mv[0], mv[1]),
		}
		Block {
			data: scratch,
			stride: 16,
		}
	}

	/// Writes the same [`block`](Self::block) to `out`, rows `stride` apart.
	pub fn predict(
		&self,
		plane: &Plane,
		(x, y): (usize, usize),
		(w, h): (usize, usize),
		mv: [i32; 2],
		out: &mut [u8],
		stride: usize,
	) {
		match self.ends(plane, (x, y), (w, h), mv) {
			// A block averaged with itself is a copy.
			Some((a, b)) => average(a, b.unwrap_or(a), w, out.chunks_mut(stride).take(h)),
			None => mc::predict(&self.mc, out, stride, plane, x, y, w, h, mv[0], mv[1]),
		}
	}

	/// The samples a [`block`](Self::block) is, or with others is the average of, or `None` where they
	/// aren't in memory.
	#[inline(always)]
	fn ends<'a>(
		&'a self,
		plane: &'a Plane,
		(x, y): (usize, usize),
		(w, h): (usize, usize),
		mv: [i32; 2],
	) -> Option<(Block<'a>, Option<Block<'a>>)> {
		// The whole sample's column and row in the padded plane.
		let [column, row] = [(x, mv[0]), (y, mv[1])].map(|(at, v)| (at + PAD) as i32 + (v >> 2));
		let within = |at: i32, size: usize, len: usize| {
			// A sample further, for the halves past the block.
			(BEFORE as i32..=(len - AFTER - size - 1) as i32).contains(&at)
		};
		if !within(column, w, plane.stride) || !within(row, h, plane.height + 2 * PAD) {
			return None;
		}
		let (column, row) = (column as usize, row as usize);
		let whole = Block {
			data: &plane.data[row * plane.stride + column..],
			stride: plane.stride,
		};
		let [fx, fy] = mv.map(|v| (v & 3) as usize);
		if (fx, fy) == (0, 0) {
			return Some((whole, None));
		}
		if !self.bands[row / BAND].wanted || !self.bands[(row + 1) / BAND].wanted {
			return None;
		}
		// The two samples a quarter sample averages, in half samples from the whole one. Off both axes they
		// are the nearest `b` or `s` and `h` or `m`, not the whole sample and the center.
		let ((u0, v0), (u1, v1)) = ((fx / 2, fy / 2), (fx.div_ceil(2), fy.div_ceil(2)));
		let (first, second) = if u0 != u1 && v0 != v1 {
			((1, 2 * v0), (2 * u0, 1))
		} else {
			((u0, v0), (u1, v1))
		};
		let at = |(u, v): (usize, usize)| -> Option<Block<'a>> {
			let (column, row) = (column + u / 2, row + v / 2);
			match (u % 2, v % 2) {
				(0, 0) => Some(Block {
					data: &plane.data[row * plane.stride + column..],
					stride: plane.stride,
				}),
				(right, below) => self.half(plane, (column, row), right + 2 * below - 1),
			}
		};
		let first_block = at(first)?;
		let second_block = if first != second { Some(at(second)?) } else { None };
		Some((first_block, second_block))
	}

	/// The half samples of a [`Band`]'s `kind` from (`column`, `row`) of the padded plane.
	#[inline(always)]
	fn half(&self, plane: &Plane, (column, row): (usize, usize), kind: usize) -> Option<Block<'_>> {
		let (first, samples) = self.try_samples(plane, row / BAND).ok()?;
		Some(Block {
			data: &samples[(3 * (row - first) + kind) * plane.stride + column..],
			stride: 3 * plane.stride,
		})
	}

	/// The first row of band `index`, and its samples, failing cleanly on OOM without poisoning
	/// the band cache.
	#[inline(always)]
	fn try_samples(&self, plane: &Plane, index: usize) -> Result<(usize, &[u8]), Error> {
		// The last band starts early enough to be whole. The padding alone is nearly as tall as one.
		let first = (index * BAND).min(plane.height + 2 * PAD - ROWS);
		if let Some(samples) = self.bands[index].samples.get() {
			return Ok((first, samples));
		}
		self.init_samples(plane, index, first)
	}

	/// Returns a non-empty scratch buffer to the pool without allocating on OOM.
	fn return_sums(&self, sums: Vec<i16>) {
		if sums.capacity() == 0 {
			return;
		}
		let mut pool = self.sums.lock().unwrap_or_else(PoisonError::into_inner);
		if pool.try_reserve(1).is_ok() {
			pool.push(sums);
		}
	}

	#[cold]
	#[inline(never)]
	fn init_samples(&self, plane: &Plane, index: usize, first: usize) -> Result<(usize, &[u8]), Error> {
		let band = &self.bands[index];
		let need = ROWS * 3 * plane.stride;
		let mut samples = std::mem::take(&mut *band.spare.lock().unwrap_or_else(PoisonError::into_inner));
		if samples.len() < need {
			if samples.try_reserve_exact(need - samples.len()).is_err() {
				*band.spare.lock().unwrap_or_else(PoisonError::into_inner) = samples;
				return Err(Error::OutOfMemory);
			}
			samples.resize(need, 0);
		} else {
			samples.truncate(need);
		}
		let sum_need = 6 * plane.stride;
		let mut sums = self
			.sums
			.lock()
			.unwrap_or_else(PoisonError::into_inner)
			.pop()
			.unwrap_or_default();
		if sums.len() < sum_need {
			if sums.try_reserve_exact(sum_need - sums.len()).is_err() {
				*band.spare.lock().unwrap_or_else(PoisonError::into_inner) = samples;
				self.return_sums(sums);
				return Err(Error::OutOfMemory);
			}
			sums.resize(sum_need, 0);
		}
		interpolate(plane, first, &mut sums, &mut samples);
		self.return_sums(sums);
		if let Err(unused) = band.samples.set(samples) {
			*band.spare.lock().unwrap_or_else(PoisonError::into_inner) = unused;
		}
		Ok((first, band.samples.get().expect("band samples initialized")))
	}
}

/// Interpolates the [`Band`] from row `first` of the padded `plane` into `samples`, where the filters
/// read no further than the padding. `sums` holds scratch space for six rows and is overwritten before read.
fn interpolate(plane: &Plane, first: usize, sums: &mut [i16], samples: &mut [u8]) {
	let stride = plane.stride;
	let rows = first.max(BEFORE)..(first + ROWS).min(plane.height + 2 * PAD - AFTER);
	let out = &mut samples[3 * stride * (rows.start - first)..];
	let done = crate::api::interpolate(&plane.data, stride, rows.start, rows.len(), sums, out);
	assert!(done, "a padded plane holds a band's footprints");
}

/// Averages the rows of `w` samples of `a` and `b`, rounding up, into those of `out`.
#[inline(always)]
fn average<'a>(a: Block<'_>, b: Block<'_>, w: usize, out: impl Iterator<Item = &'a mut [u8]>) {
	match w {
		8 => average_rows::<8>(a, b, out),
		_ => average_rows::<16>(a, b, out),
	}
}

#[inline(always)]
fn average_rows<'a, const W: usize>(a: Block<'_>, b: Block<'_>, out: impl Iterator<Item = &'a mut [u8]>) {
	for (y, out) in out.enumerate() {
		let (a, b) = (a.row::<W>(y), b.row::<W>(y));
		// The shape the compiler finds the vectors' own rounding average for.
		let row: [u8; W] = std::array::from_fn(|x| ((u16::from(a[x]) + u16::from(b[x]) + 1) >> 1) as u8);
		out[..W].copy_from_slice(&row);
	}
}

#[cfg(test)]
mod test;
