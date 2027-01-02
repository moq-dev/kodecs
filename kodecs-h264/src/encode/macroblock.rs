//! Macroblock analysis: each prediction mode's cost by SATD, then the chosen mode's
//! residual transformed, quantized, and reconstructed into the picture with the decoder's own
//! prediction and inverse transforms, so the reconstruction is what a decoder outputs.

mod high;
mod inter;

#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::decode::intra::{self, Edges};
use crate::decode::macroblock::{Context, Kind, Mb, raster};
use crate::decode::mc::{PAD, Plane};
use crate::decode::picture::{Motion, Picture};
use crate::decode::state::Mbs;
use crate::decode::tables::chroma_qp;
use crate::decode::transform::{self, FLAT_4X4};
use crate::syntax::Error;
use crate::{PlaneRef, Yuv420};

use super::bits::{Bits, SCALE};
use super::cabac::{self, Neighbour};
use super::intra::Predictions;
use super::kernels::{self, Block, Levels, Quant};
use super::rows::Around;
#[cfg(not(target_arch = "wasm32"))]
use super::rows::{Grid, Pool, Task};
use super::scroll::Scroll;
use super::slice::Row;
use super::transform::{quant_chroma_dc, quant_luma_dc};

/// A frame's samples, padded to whole macroblocks by repeating the last column and row. Only the
/// macroblocks that reach past the frame are copied.
#[derive(Debug)]
pub struct Source<'a> {
	/// Y, Cb, and Cr.
	planes: [Padded<'a>; 3],
	/// Whether the frame [looks](Self::looks_rendered) drawn by a computer.
	pub rendered: bool,
	/// QP reductions in raster order, empty when the frame uses a uniform QP.
	pub lower: Vec<u8>,
	/// The whole-sample vector [`complexity`] found each macroblock at, if it searched.
	pub motion: Vec<[i32; 2]>,
}

/// A plane of a [`Source`].
#[derive(Debug)]
struct Padded<'a> {
	frame: Block<'a>,
	/// The width and height of the macroblocks the frame has whole.
	whole: (usize, usize),
	/// Those right of them, each row a macroblock wide, then all below.
	right: Vec<u8>,
	below: Vec<u8>,
	/// The padded width.
	stride: usize,
}

/// Read-only view of one macroblock-padded plane, whether borrowed from [`Source`] or reused
/// from [`OwnedSource`].
#[derive(Debug, Clone, Copy)]
struct PlaneView<'a> {
	frame: Block<'a>,
	whole: (usize, usize),
	right: &'a [u8],
	below: &'a [u8],
	stride: usize,
}

impl<'a> PlaneView<'a> {
	#[inline(always)]
	fn block(&self, x: usize, y: usize) -> Block<'a> {
		let (data, x, y, stride) = if y >= self.whole.1 {
			(self.below, x, y - self.whole.1, self.stride)
		} else if x >= self.whole.0 {
			(self.right, x - self.whole.0, y, self.stride - self.whole.0)
		} else {
			(self.frame.data, x, y, self.frame.stride)
		};
		Block {
			data: &data[y * stride + x..],
			stride,
		}
	}
}

/// Read-only view of either a borrowed [`Source`] (single-threaded / `wasm32`) or a reused
/// [`OwnedSource`] (persistent multi-threaded pool).
#[derive(Debug, Clone, Copy)]
pub struct SourceView<'a> {
	planes: [PlaneView<'a>; 3],
	/// Whether the frame looks drawn by a computer.
	pub rendered: bool,
	/// QP reductions in raster order, empty when the frame uses a uniform QP.
	pub lower: &'a [u8],
	/// The whole-sample vector complexity found each macroblock at, if it searched.
	pub motion: &'a [[i32; 2]],
}

impl<'a> SourceView<'a> {
	/// The part of a macroblock from (`x`, `y`) of plane `index`.
	#[inline(always)]
	pub(super) fn block(&self, index: usize, x: usize, y: usize) -> Block<'a> {
		self.planes[index].block(x, y)
	}
}

/// A plane of an [`OwnedSource`], already padded to whole macroblocks.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
struct OwnedPlane {
	data: Vec<u8>,
	stride: usize,
	height: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl OwnedPlane {
	fn allocate(width_mbs: usize, height_mbs: usize, size: usize) -> Result<Self, Error> {
		let stride = width_mbs.checked_mul(size).ok_or(Error::Range)?;
		let height = height_mbs.checked_mul(size).ok_or(Error::Range)?;
		let len = stride.checked_mul(height).ok_or(Error::Range)?;
		let mut data = Vec::new();
		data.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
		data.resize(len, 0);
		Ok(Self { data, stride, height })
	}

	fn load(&mut self, plane: &PlaneRef<'_>) {
		let stride = self.stride;
		if plane.stride == stride && plane.width == stride {
			self.data[..plane.height * stride].copy_from_slice(&plane.data[..plane.height * stride]);
		} else {
			for y in 0..plane.height {
				let src = &plane.data[y * plane.stride..][..plane.width];
				let dst = &mut self.data[y * stride..][..stride];
				dst[..plane.width].copy_from_slice(src);
				if plane.width < stride {
					dst[plane.width..].fill(src[plane.width - 1]);
				}
			}
		}
		if plane.height < self.height {
			let last = (plane.height - 1) * stride;
			for y in plane.height..self.height {
				self.data.copy_within(last..last + stride, y * stride);
			}
		}
	}

	#[inline]
	fn as_view(&self) -> PlaneView<'_> {
		PlaneView {
			frame: Block {
				data: &self.data,
				stride: self.stride,
			},
			whole: (self.stride, self.height),
			right: &[],
			below: &[],
			stride: self.stride,
		}
	}
}

/// Reusable macroblock-padded frame buffer shared across persistent worker threads.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub(super) struct OwnedSource {
	planes: [OwnedPlane; 3],
	pub rendered: bool,
	pub lower: Vec<u8>,
	pub motion: Vec<[i32; 2]>,
}

#[cfg(not(target_arch = "wasm32"))]
impl OwnedSource {
	pub fn allocate(width_mbs: usize, height_mbs: usize) -> Result<Self, Error> {
		Ok(Self {
			planes: [
				OwnedPlane::allocate(width_mbs, height_mbs, 16)?,
				OwnedPlane::allocate(width_mbs, height_mbs, 8)?,
				OwnedPlane::allocate(width_mbs, height_mbs, 8)?,
			],
			rendered: false,
			lower: Vec::new(),
			motion: Vec::new(),
		})
	}

	pub fn load(&mut self, frame: Yuv420<'_>, (width, height): (usize, usize)) -> Result<(), Error> {
		validate_frame(frame, (width, height))?;
		self.planes[0].load(&frame.y);
		self.planes[1].load(&frame.cb);
		self.planes[2].load(&frame.cr);
		self.lower.clear();
		self.motion.clear();
		self.rendered = looks_rendered(&self.as_view(), (width.div_ceil(16), height.div_ceil(16)));
		Ok(())
	}

	pub fn adapt(&mut self, (width, height): (usize, usize)) -> Result<(), Error> {
		let view = SourceView {
			planes: std::array::from_fn(|i| self.planes[i].as_view()),
			rendered: self.rendered,
			lower: &[],
			motion: &[],
		};
		adapt_into(&view, (width, height), &mut self.lower)
	}

	#[inline]
	pub fn as_view(&self) -> SourceView<'_> {
		SourceView {
			planes: std::array::from_fn(|i| self.planes[i].as_view()),
			rendered: self.rendered,
			lower: &self.lower,
			motion: &self.motion,
		}
	}
}

pub(super) fn validate_frame(frame: Yuv420<'_>, (width, height): (usize, usize)) -> Result<(), Error> {
	let Yuv420 { y, cb, cr } = frame;
	for (index, plane) in [y, cb, cr].into_iter().enumerate() {
		let shift = usize::from(index > 0);
		let (width, height) = (width >> shift, height >> shift);
		let span = (height - 1)
			.checked_mul(plane.stride)
			.and_then(|rows| rows.checked_add(width));
		if (plane.width, plane.height) != (width, height)
			|| plane.stride < width
			|| span.is_none_or(|span| plane.data.len() < span)
		{
			return Err(Error::Range);
		}
	}
	Ok(())
}

fn looks_rendered(src: &SourceView<'_>, (width, height): (usize, usize)) -> bool {
	let sampled = (0..width * height).step_by(SAMPLED);
	let total = sampled.len();
	let repeating = sampled.filter(|n| src.block(0, 16 * (n % width), 16 * (n / width)).drawn());
	2 * repeating.count() > total
}

fn adapt_into(src: &SourceView<'_>, (width, height): (usize, usize), lower: &mut Vec<u8>) -> Result<(), Error> {
	lower.clear();
	if src.rendered {
		return Ok(());
	}
	let count = width * height;
	let mut activity = Vec::new();
	activity.try_reserve_exact(count).map_err(|_| Error::OutOfMemory)?;
	for n in 0..count {
		let block = src.block(0, 16 * (n % width), 16 * (n / width));
		activity.push(f64::from(block.deviation() + NOISE).log2());
	}
	let mean = activity.iter().sum::<f64>() / count as f64;
	if lower.capacity() < count {
		lower
			.try_reserve_exact(count - lower.len())
			.map_err(|_| Error::OutOfMemory)?;
	}
	lower.extend(
		activity
			.into_iter()
			.map(|value| (mean - value).clamp(0.0, MAX_ADAPT as f64).round() as u8),
	);
	Ok(())
}

impl<'a> Padded<'a> {
	/// Pads `plane` to a multiple of `size` either way.
	fn new(plane: &PlaneRef<'a>, size: usize) -> Result<Self, Error> {
		let whole = (plane.width / size * size, plane.height / size * size);
		let stride = plane.width.next_multiple_of(size);
		let copy = |out: &mut Vec<u8>, y: usize, from: usize| {
			let row = &plane.data[y.min(plane.height - 1) * plane.stride..][..plane.width];
			out.extend_from_slice(&row[from..]);
			out.resize(out.len() + stride - plane.width, row[plane.width - 1]);
		};
		let (mut right, mut below) = (Vec::new(), Vec::new());
		if stride > whole.0 {
			right
				.try_reserve_exact(size * whole.1)
				.map_err(|_| Error::OutOfMemory)?;
			(0..whole.1).for_each(|y| copy(&mut right, y, whole.0));
		}
		if plane.height > whole.1 {
			below.try_reserve_exact(stride * size).map_err(|_| Error::OutOfMemory)?;
			(whole.1..whole.1 + size).for_each(|y| copy(&mut below, y, 0));
		}
		Ok(Self {
			frame: Block {
				data: plane.data,
				stride: plane.stride,
			},
			whole,
			right,
			below,
			stride,
		})
	}

	#[inline]
	fn as_view(&self) -> PlaneView<'_> {
		PlaneView {
			frame: self.frame,
			whole: self.whole,
			right: &self.right,
			below: &self.below,
			stride: self.stride,
		}
	}

	/// The part of a macroblock from (`x`, `y`).
	#[cfg(test)]
	#[inline]
	fn block(&self, x: usize, y: usize) -> Block<'_> {
		self.as_view().block(x, y)
	}
}

/// What [`Source::adapt`] adds to a macroblock's deviation, 4 levels a sample, so that a camera's noise doesn't
/// tell flat ones apart.
const NOISE: u32 = 4 * 256;

/// The furthest [`Source::adapt`] lowers a QP, which halves the quantization step.
pub(super) const MAX_ADAPT: usize = 6;

/// One macroblock in how many [`Source::looks_rendered`] counts, which divides no common picture's width in
/// macroblocks, so that every column counts.
const SAMPLED: usize = 17;

impl<'a> Source<'a> {
	/// The Y, Cb, and Cr planes of a frame of `width` by `height`, or `Range` where they aren't.
	pub fn new(frame: Yuv420<'a>, (width, height): (usize, usize)) -> Result<Self, Error> {
		validate_frame(frame, (width, height))?;
		let Yuv420 { y, cb, cr } = frame;
		let mut src = Self {
			planes: [Padded::new(&y, 16)?, Padded::new(&cb, 8)?, Padded::new(&cr, 8)?],
			rendered: false,
			lower: Vec::new(),
			motion: Vec::new(),
		};
		src.rendered = looks_rendered(&src.as_view(), (width.div_ceil(16), height.div_ceil(16)));
		Ok(src)
	}

	/// Flat macroblocks show more error. Compute how far to lower their QPs just once,
	/// before rate control can retry the picture. Rendered frames keep a uniform QP.
	pub fn adapt(&mut self, (width, height): (usize, usize)) -> Result<(), Error> {
		let view = SourceView {
			planes: std::array::from_fn(|i| self.planes[i].as_view()),
			rendered: self.rendered,
			lower: &[],
			motion: &[],
		};
		adapt_into(&view, (width, height), &mut self.lower)
	}

	#[inline]
	pub fn as_view(&self) -> SourceView<'_> {
		SourceView {
			planes: std::array::from_fn(|i| self.planes[i].as_view()),
			rendered: self.rendered,
			lower: &self.lower,
			motion: &self.motion,
		}
	}

	/// The part of a macroblock from (`x`, `y`) of plane `index`.
	#[cfg(test)]
	#[inline]
	fn block(&self, index: usize, x: usize, y: usize) -> Block<'_> {
		self.planes[index].block(x, y)
	}
}

/// The index of sample (`x`, `y`) of a picture plane.
fn at(plane: &Plane, x: usize, y: usize) -> usize {
	(y + PAD) * plane.stride + x + PAD
}

/// The block at (`x`, `y`) of a picture plane.
fn block(plane: &Plane, x: usize, y: usize) -> Block<'_> {
	Block {
		data: &plane.data[at(plane, x, y)..],
		stride: plane.stride,
	}
}

/// The complexity of a picture's macroblocks, cumulative by row, together with the shares from
/// macroblocks that prefer intra over a non-matching co-located reference and from all non-still
/// macroblocks (moved or intra) rather than refinements of a still picture.
pub(super) struct Complexity {
	pub rows: Vec<u64>,
	pub intra: u64,
	pub new: u64,
}

impl Complexity {
	pub fn total(&self) -> u64 {
		self.rows.last().copied().unwrap_or(0)
	}
}

/// Single-threaded [`complexity`] without synchronization or cell-grid overhead.
pub(super) fn complexity_single(
	src: &mut Source<'_>,
	reference: Option<(&Picture, Option<&Scroll>)>,
	(width_mbs, height_mbs): (usize, usize),
) -> Result<Complexity, Error> {
	let mut sums = Vec::new();
	sums.try_reserve_exact(height_mbs).map_err(|_| Error::OutOfMemory)?;
	let mut prev = Vec::new();
	prev.try_reserve_exact(width_mbs).map_err(|_| Error::OutOfMemory)?;
	let mut cur = Vec::new();
	cur.try_reserve_exact(width_mbs).map_err(|_| Error::OutOfMemory)?;
	let mut motion = Vec::new();
	if reference.is_some() {
		motion
			.try_reserve_exact(width_mbs * height_mbs)
			.map_err(|_| Error::OutOfMemory)?;
	}
	let view = src.as_view();
	let mut total = 0;
	let mut intra = 0;
	let mut new = 0;
	for y in 0..height_mbs {
		cur.clear();
		let mut sum = 0u64;
		for mx in 0..width_mbs {
			let left = mx.checked_sub(1).map(|x| cur[x]).unwrap_or_default();
			let upper = prev.get(mx).copied().unwrap_or_default();
			let (cost, mv, kind) = estimate(&view, reference, (16 * mx, 16 * y), [left, upper]);
			let cost = u64::from(cost);
			sum += cost;
			match kind {
				Estimate::Intra => {
					intra += cost;
					new += cost;
				}
				Estimate::Moved => new += cost,
				Estimate::Still => {}
			}
			cur.push(mv);
		}
		total += sum;
		sums.push(total);
		if reference.is_some() {
			motion.extend_from_slice(&cur);
		}
		std::mem::swap(&mut prev, &mut cur);
	}
	src.motion = motion;
	Ok(Complexity { rows: sums, intra, new })
}

/// Multi-threaded [`complexity`] on the persistent worker pool and reusable cell grid.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn complexity_parallel(
	pool: &Pool<Mb>,
	caller: &mut Mb,
	source: &mut Arc<OwnedSource>,
	grid: &mut Arc<Grid<[i32; 2]>>,
	reference: Option<Arc<super::Reference>>,
	(width_mbs, height_mbs): (usize, usize),
) -> Result<Complexity, Error> {
	struct ComplexityTask {
		source: Arc<OwnedSource>,
		grid: Arc<Grid<[i32; 2]>>,
		reference: Option<Arc<super::Reference>>,
		width_mbs: usize,
		claimed: AtomicUsize,
		stop: AtomicBool,
		row_sums: Vec<[AtomicUsize; 3]>,
	}

	impl Task<Mb> for ComplexityTask {
		fn run(&self, _worker: &mut Mb) {
			let view = self.source.as_view();
			let reference = self
				.reference
				.as_deref()
				.map(|r| (&r.picture, view.rendered.then_some(&r.scroll)));
			loop {
				let y = self.claimed.fetch_add(1, Ordering::Relaxed);
				let Some(mut row) = self.grid.row(y, &self.stop) else {
					return;
				};
				let (mut sum, mut intra, mut new) = (0usize, 0usize, 0usize);
				for mx in 0..self.width_mbs {
					let Some(around) = row.around() else { return };
					let vectors = [around.a, around.b].map(|mv| mv.copied().unwrap_or_default());
					let (cost, mv, kind) = estimate(&view, reference, (16 * mx, 16 * y), vectors);
					let cost = cost as usize;
					sum += cost;
					match kind {
						Estimate::Intra => {
							intra += cost;
							new += cost;
						}
						Estimate::Moved => new += cost,
						Estimate::Still => {}
					}
					row.push(mv);
				}
				self.row_sums[y][0].store(sum, Ordering::Relaxed);
				self.row_sums[y][1].store(intra, Ordering::Relaxed);
				self.row_sums[y][2].store(new, Ordering::Relaxed);
			}
		}

		fn abort(&self) {
			self.stop.store(true, Ordering::Release);
		}
	}

	let mut sums = Vec::new();
	sums.try_reserve_exact(height_mbs).map_err(|_| Error::OutOfMemory)?;
	let mut row_sums = Vec::new();
	row_sums.try_reserve_exact(height_mbs).map_err(|_| Error::OutOfMemory)?;
	row_sums.resize_with(height_mbs, || {
		[AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)]
	});
	if reference.is_some() {
		let src = Arc::get_mut(source).expect("sole owner of source");
		let count = width_mbs * height_mbs;
		if src.motion.capacity() < count {
			src.motion
				.try_reserve_exact(count - src.motion.len())
				.map_err(|_| Error::OutOfMemory)?;
		}
	}

	let has_ref = reference.is_some();
	let task = Arc::new(ComplexityTask {
		source: Arc::clone(source),
		grid: Arc::clone(grid),
		reference,
		width_mbs,
		claimed: AtomicUsize::new(0),
		stop: AtomicBool::new(false),
		row_sums,
	});
	struct GridReset<'a> {
		grid: &'a mut Arc<Grid<[i32; 2]>>,
		rows: usize,
		done: bool,
	}
	impl Drop for GridReset<'_> {
		fn drop(&mut self) {
			if !self.done
				&& let Some(grid) = Arc::get_mut(self.grid)
			{
				grid.reset(self.rows);
			}
		}
	}
	let mut reset_guard = GridReset {
		grid,
		rows: height_mbs,
		done: false,
	};
	let task = pool.execute(caller, task);
	let task = Arc::try_unwrap(task).ok().expect("all workers finished");
	let (mut total, mut intra, mut new) = (0u64, 0u64, 0u64);
	for [sum, row_intra, row_new] in &task.row_sums {
		total += sum.load(Ordering::Relaxed) as u64;
		intra += row_intra.load(Ordering::Relaxed) as u64;
		new += row_new.load(Ordering::Relaxed) as u64;
		sums.push(total);
	}
	drop(task);
	reset_guard.done = true;
	let grid_mut = Arc::get_mut(reset_guard.grid).expect("sole owner of complexity grid");
	if has_ref {
		let src = Arc::get_mut(source).expect("sole owner of source");
		src.motion.clear();
		grid_mut.reset_into(height_mbs, &mut src.motion);
	} else {
		grid_mut.reset(height_mbs);
	}
	Ok(Complexity { rows: sums, intra, new })
}

/// How [`estimate`] classifies a macroblock's residual relative to the co-located reference.
#[derive(Clone, Copy)]
enum Estimate {
	/// Unmatched by the reference: intra-preferred new content (scene cut, slide change, new area).
	Intra,
	/// Better matched at a nonzero vector than co-located: inter motion or scroll.
	Moved,
	/// Co-located match (zero vector): refinement of a still picture.
	Still,
}

/// The complexity of the macroblock at (`x0`, `y0`), the vector it is at, and its [`Estimate`]
/// class, given the left and upper macroblocks'.
fn estimate(
	src: &SourceView<'_>,
	reference: Option<(&Picture, Option<&Scroll>)>,
	(x0, y0): (usize, usize),
	[left, upper]: [[i32; 2]; 2],
) -> (u32, [i32; 2], Estimate) {
	let samples = src.block(0, x0, y0).diagonal();
	let intra = || {
		let mut flat = [0; 16];
		for (b, flat) in flat.as_chunks_mut::<4>().0.iter_mut().enumerate() {
			let sum: u32 = samples
				.iter()
				.flat_map(|row| &row[4 * b..4 * b + 4])
				.map(|&s| u32::from(s))
				.sum();
			*flat = [((sum + 8) / 16) as u8; 4];
		}
		kernels::satd(&samples, &[flat; 4]).iter().sum::<u32>()
	};
	let Some((reference, scroll)) = reference else {
		return (intra(), [0, 0], Estimate::Intra);
	};
	let plane = &reference.planes[0];
	// Within the padding motion compensation reads.
	let (pad, (w, h)) = (PAD as i32, (plane.width as i32, plane.height as i32));
	let range = [
		-pad - x0 as i32..=w + pad - 16 - x0 as i32,
		-pad - y0 as i32..=h + pad - 16 - y0 as i32,
	];
	let cost = |mv: [i32; 2]| {
		let start = (y0 as i32 + mv[1] + pad) as usize * plane.stride + (x0 as i32 + mv[0] + pad) as usize;
		let block = Block {
			data: &plane.data[start..],
			stride: plane.stride,
		};
		kernels::satd(&samples, &block.diagonal()).iter().sum::<u32>()
	};
	let within = |mv: &[i32; 2]| range[0].contains(&mv[0]) && range[1].contains(&mv[1]);
	let zero = cost([0, 0]);
	let mut best = (zero, [0, 0]);
	let temporal = reference.motion.mv[y0 / 16 * (plane.width / 16) + x0 / 16][0][0].map(|v| (i32::from(v) + 2) >> 2);
	let seeds = [[0, 0], left, upper, temporal];
	for (i, mv) in seeds.iter().enumerate().skip(1) {
		if within(mv) && !seeds[..i].contains(mv) {
			best = best.min((cost(*mv), *mv));
		}
	}
	let mut last = None;
	for _ in 0..SEARCH_STEPS {
		if best.0 <= MATCH {
			break;
		}
		let from @ (_, [x, y]) = best;
		for mv in [[x - 1, y], [x + 1, y], [x, y - 1], [x, y + 1]] {
			// The vector it just left already lost to this one.
			if within(&mv) && Some(mv) != last {
				let step = (cost(mv), mv);
				if step.0 < from.0 {
					best = best.min(step);
				}
			}
		}
		if best == from {
			break;
		}
		last = Some(from.1);
	}
	// An exact match, as most of a still screen is, needs no other estimate.
	if best.0 == 0 {
		return (0, best.1, Estimate::Still);
	}
	let intra = intra();
	// Where local search fails, try the one scroll the block's sums match best. As in the macroblock's own
	// search, a slightly better match far off isn't its motion.
	if let Some(scroll) = scroll
		&& 2 * best.0 > intra
		&& best.0.min(intra) > MATCH
		&& let Some((_, mv)) = scroll.nearest(plane, src.block(0, x0, y0), (x0, y0))
	{
		let far = cost(mv);
		if far < best.0 / 8 * 5 {
			best = (far, mv);
		}
	}
	let kind = if zero > MATCH && intra <= best.0 {
		Estimate::Intra
	} else if best.0 < zero {
		Estimate::Moved
	} else {
		Estimate::Still
	};
	(intra.min(best.0), best.1, kind)
}

/// The SATD of a block's 64 samples two levels off, at which [`complexity`]'s search has a match and stops.
/// A still frame's error is less, and is what's left to code of it rather than motion.
const MATCH: u32 = 256;

/// The most single-sample steps [`complexity`]'s search takes from its best candidate.
const SEARCH_STEPS: usize = 2;

/// Scales a 4x4 block's `levels`, from scan position 1 where the DC coefficient `dc` was coded
/// apart, and adds their inverse transform to the prediction at (`x`, `y`) of `plane`.
fn add(plane: &mut Plane, x: usize, y: usize, levels: &[i32; 16], qp: i32, dc: Option<i32>) -> Result<(), Error> {
	let mut d = [0; 16];
	transform::scale(levels, usize::from(dc.is_some()), qp, dc, &FLAT_4X4, &mut d)?;
	let (stride, start) = (plane.stride, at(plane, x, y));
	transform::add4x4(&d, &mut plane.data[start..], stride);
	Ok(())
}

/// Empties `mb` for a macroblock of `kind`, which then sets the levels and syntax it codes.
fn start(mb: &mut Mb, kind: Kind) {
	mb.reset();
	mb.kind = kind;
	mb.cbp = 0;
}

/// What an `I_NxN` block's `mode` codes as after its `predicted` one: `rem_intra_pred_mode`, or -1 for the same.
fn remaining(mode: u8, predicted: u8) -> i8 {
	match mode {
		_ if mode == predicted => -1,
		_ if mode < predicted => mode as i8,
		_ => mode as i8 - 1,
	}
}

/// How a macroblock is predicted, which its [`Mb`] codes relative to its neighbours.
#[derive(Debug, Clone, Copy)]
enum Prediction {
	/// From the reference at each quadrant's vector in quarter samples.
	Inter([[i32; 2]; 4]),
	/// From the picture, by each 4x4 block's mode in raster order.
	Intra([u8; 16]),
}

impl Prediction {
	/// What an intra macroblock other than `I_NxN` has its neighbours take its modes as: DC.
	const DC: Self = Self::Intra([2; 16]);
}

/// What a coded macroblock leaves for the macroblocks after it and the deblocking filter.
#[derive(Debug)]
pub struct Coded {
	/// Each quadrant's vector, unless it is intra predicted.
	mv: Option<[[i16; 2]; 4]>,
	/// List 0 reference index by partition quadrant.
	ref_idx: [u8; 4],
	/// The source picture by quadrant, as its tag plus 1, since 0 is none.
	ref_tags: [u64; 4],
	/// The Intra 4x4 mode of each block in raster order, DC where it has none.
	modes: [u8; 16],
	/// `TotalCoeff` of its right blocks and its bottom ones, as [`Context`]'s `left` and `top`
	/// hold a neighbour's.
	right: [i8; 8],
	bottom: [i8; 8],
	/// Its last row of Y, Cb, and Cr samples, before the deblocking filter.
	luma: [u8; 16],
	chroma: [[u8; 8]; 2],
	/// The QP it codes, or `None` if it keeps that of the macroblock before it, which may be in a row still
	/// being coded.
	qp: Option<u8>,
	/// Whether it is `I_PCM`, which the deblocking filter takes as QP 0 (8.7.2.2).
	pcm: bool,
	/// [`Mbs::transform_8x8`] and [`Mbs::coded`].
	transform_8x8: bool,
	coded: u16,
	/// What the CABAC syntax of later macroblocks reads of its own.
	syntax: Neighbour,
}

impl Coded {
	/// Whether the macroblock isn't skipped and has a vector between whole samples.
	pub fn fractional(&self) -> bool {
		!self.syntax.skipped() && self.mv.is_some_and(|mv| mv.as_flattened().iter().any(|v| v % 4 != 0))
	}

	/// Records macroblock `addr` of the picture `tag` for the deblocking filter and the next
	/// picture's motion search. `qp` is that of the macroblock before it, then its own.
	pub fn store(&self, addr: usize, qp: &mut u8, motion: &mut Motion, mbs: &mut Mbs) {
		motion.intra[addr] = self.mv.is_none();
		if let Some(mv) = self.mv {
			for (at, out) in motion.mv[addr][0].iter_mut().enumerate() {
				*out = mv[at % 4 / 2 + at / 8 * 2];
			}
			motion.ref_idx[addr][0] = self.ref_idx.map(|v| v as i8);
			motion.refs[addr][0] = self.ref_tags;
		}
		mbs.uniform[addr] = self.mv.is_some_and(|mv| mv == [mv[0]; 4]) && self.ref_tags == [self.ref_tags[0]; 4];
		*qp = self.qp.unwrap_or(*qp);
		mbs.qp[addr] = if self.pcm { 0 } else { *qp as i8 };
		mbs.transform_8x8[addr] = self.transform_8x8;
		mbs.coded[addr] = self.coded;
	}
}

/// How a macroblock of one QP codes.
#[derive(Debug)]
pub struct Step {
	/// `QPY`.
	pub qp: i32,
	/// The weight of a bit against a unit of SATD.
	pub lambda: u32,
	/// The weight of a bit against a unit of squared error, in 256ths, since at low QPs it is under 1.
	pub error: u32,
	/// `QPY`'s quantization of whole luma blocks, and of Intra 16x16's, whose DC is coded apart.
	pub luma: Quant,
	pub luma_ac: Quant,
	/// `QPC`'s quantization of chroma blocks, whose DC is coded apart.
	pub chroma_ac: Quant,
	/// The same for inter macroblocks.
	pub inter: Quant,
	pub inter_chroma: Quant,
}

impl Step {
	/// Coding at `qp`, a bit weighing `weight` times what it does in camera frames against SATD and `error` against
	/// squared error at QP 12, and inter blocks [rounding](Quant::new) by `rounding`.
	pub fn new(qp: u8, weight: f64, error: f64, rounding: u32) -> Self {
		let (qp, qpc) = (i32::from(qp), chroma_qp(qp.into()));
		// Bits against SATD, rather than the squared error `2^((QP - 12) / 3)` weighs.
		let lambda = weight * ((f64::from(qp) - 12.0) / 6.0).exp2();
		Self {
			qp,
			lambda: lambda.round().max(1.0) as u32,
			error: (256.0 * error * ((f64::from(qp) - 12.0) / 3.0).exp2()).round() as u32,
			luma: Quant::new(qp, true, kernels::INTRA),
			luma_ac: Quant::new(qp, false, kernels::INTRA),
			chroma_ac: Quant::new(qpc, false, kernels::INTRA),
			inter: Quant::new(qp, true, rounding),
			inter_chroma: Quant::new(qpc, false, rounding),
		}
	}
}

/// What coding one row of a picture's macroblocks needs.
pub struct Coder<'a> {
	/// The frame being coded.
	pub src: &'a SourceView<'a>,
	/// The picture a P picture predicts from.
	pub references: &'a [&'a super::Reference],
	/// The row's index.
	pub y: usize,
	/// The row's reconstruction, before the deblocking filter, with the last samples of the row
	/// above over it.
	pub planes: &'a mut [Plane; 3],
	/// How the current macroblock's QP codes.
	pub step: &'a Step,
	/// What the prediction syntax takes.
	pub bits: &'a Bits,
	/// Vertical motion limit in quarter samples.
	pub max_vmv: i32,
	/// `transform_8x8_mode_flag`.
	pub high: bool,
}

impl Coder<'_> {
	/// The cost of `bits`, as [`Bits`] counts them.
	fn weigh(&self, bits: u32) -> u32 {
		self.step.lambda * bits / SCALE
	}

	/// The source block at (`x`, `y`) of the row's part of plane `index`.
	fn source(&self, index: usize, x: usize, y: usize) -> Block<'_> {
		let height = if index == 0 { 16 } else { 8 };
		self.src.block(index, x, height * self.y + y)
	}

	/// Codes macroblock `mx` onto the end of the `row`, returning what it leaves. `ctx` is any
	/// of the slice's, and `mb` holds the macroblock's syntax.
	pub fn write(
		&mut self,
		mx: usize,
		around: &Around<'_, Coded>,
		ctx: &Context,
		mb: &mut Mb,
		row: &mut Row,
	) -> Result<Coded, Error> {
		let qp = self.step.qp as u8;
		self.above(mx, around);
		let ctx = Context {
			left: around.a.map_or([-1; 8], |a| a.right),
			top: around.b.map_or([-1; 8], |b| b.bottom),
			..*ctx
		};
		let near = [around.a, around.b].map(|n| n.map(|n| &n.syntax));
		let coded = self.code(mx, around, mb).and_then(|prediction| {
			row.push(&ctx, near, qp, mb)?;
			Ok(prediction)
		});
		let prediction = match coded {
			Err(Error::Range) => {
				self.pcm(mx, mb);
				row.push(&ctx, near, qp, mb)?;
				Prediction::DC
			}
			coded => coded?,
		};
		Ok(self.leave(mx, mb, prediction))
	}

	/// The SATD of the luma prediction in the row of its macroblock at `x`.
	fn satd16(&self, x: usize) -> u32 {
		kernels::satd16(self.source(0, x, 0), block(&self.planes[0], x, 0))
	}

	/// Row `row` of 4x4 blocks of the macroblock at `x`, quantized from the luma prediction in the
	/// row.
	fn quantize_luma(&self, x: usize, row: usize, quant: &Quant) -> Levels {
		kernels::quantize(
			&self.source(0, x, 0).strip(4 * row),
			&block(&self.planes[0], x, 0).strip(4 * row),
			quant,
		)
	}

	/// Copies the samples macroblock `mx`'s prediction reads of the row above, past those the
	/// macroblock before it did, over the row.
	fn above(&mut self, mx: usize, around: &Around<'_, Coded>) {
		let first = if mx == 0 { around.b } else { None };
		for (mx, coded) in [(mx, first), (mx + 1, around.c)] {
			let Some(coded) = coded else { continue };
			let [luma, chroma @ ..] = &mut *self.planes;
			let start = at(luma, 16 * mx, 0) - luma.stride;
			luma.data[start..start + 16].copy_from_slice(&coded.luma);
			for (plane, samples) in chroma.iter_mut().zip(&coded.chroma) {
				let start = at(plane, 8 * mx, 0) - plane.stride;
				plane.data[start..start + 8].copy_from_slice(samples);
			}
		}
	}

	/// Chooses macroblock `mx`'s prediction, codes its residual, and reconstructs it, failing
	/// with `Range` where a coefficient leaves the range the decoder scales, which `I_PCM` codes
	/// instead.
	fn code(&mut self, mx: usize, around: &Around<'_, Coded>, mb: &mut Mb) -> Result<Prediction, Error> {
		let x0 = 16 * mx;
		let mut inter = if !self.references.is_empty() {
			let legacy = self.references.len() == 1;
			let motion = inter::Predictors::new(around, 0, legacy);
			if self.probe_skip(x0, &self.references[0].picture, &self.references[0].halves, motion.skip) {
				start(mb, Kind::Skip);
				return Ok(Prediction::Inter([motion.skip; 4]));
			}
			let first = self.references[0];
			let mut best = self.search(x0, &first.picture, &first.halves, 0, motion);
			for (index, reference) in self.references.iter().enumerate().skip(1) {
				if best.cost <= inter::SCROLL_FLOOR * self.step.lambda {
					break;
				}
				let motion = inter::Predictors::new(around, index as u8, false);
				let candidate = self.search(x0, &reference.picture, &reference.halves, index as u8, motion);
				if candidate.cost < best.cost {
					best = candidate;
				}
			}
			Some(best)
		} else {
			None
		};
		let edges = Edges {
			left: around.a.is_some(),
			top: around.b.is_some(),
			top_left: around.d.is_some(),
			top_right: false,
		};
		let mut best16 = (u32::MAX, 0);
		for mode in 0..4 {
			if intra::pred16x16(&mut self.planes[0], x0, 0, mode, edges).is_ok() {
				let cost = self.satd16(x0);
				best16 = best16.min((cost, mode));
			}
		}
		best16.0 += self.weigh(self.bits.intra);
		// A block that intra predicts nearly as well is new, and the smaller its partitions, the more of
		// them something unrelated matches, whose vectors and lost intra modes cost its neighbours.
		if let Some(candidate) = &mut inter
			&& candidate.cost + candidate.cost / 4 <= best16.0
		{
			self.split(x0, candidate);
		}
		let limit = inter
			.as_ref()
			.map_or(best16.0, |candidate| candidate.cost.min(best16.0));
		// 4x4 modes rarely save a third of 16x16's cost, so past that inter's lead stands.
		let settled = inter
			.as_ref()
			.is_some_and(|candidate| candidate.cost + candidate.cost / 2 < best16.0);
		let intra4x4 = if settled {
			None
		} else if self.high {
			self.intra_nxn(x0, around, limit, mb)?
		} else {
			self.intra4x4(x0, around, limit, mb)?
		};
		let prediction = match intra4x4 {
			Some(modes) => Prediction::Intra(modes),
			None => {
				if let Some(candidate) = inter
					&& candidate.cost <= best16.0
				{
					self.inter(x0, &candidate, mb)?;
					return Ok(Prediction::Inter(candidate.mvs));
				}
				self.intra16x16(x0, best16.1, edges, mb)?;
				Prediction::DC
			}
		};
		self.chroma(x0 / 2, edges, mb)?;
		Ok(prediction)
	}

	/// Codes the luma of the macroblock at `x0` as `I_NxN`, each 4x4 block predicted with its
	/// cheapest mode and reconstructed before the next, stopping once another mode wins.
	fn intra4x4(
		&mut self,
		x0: usize,
		around: &Around<'_, Coded>,
		limit: u32,
		mb: &mut Mb,
	) -> Result<Option<[u8; 16]>, Error> {
		start(mb, Kind::INxN);
		// x264's estimate of what coding sixteen modes and their residuals costs over one.
		let mut cost = 24 * self.step.lambda + self.weigh(self.bits.intra);
		let mut modes = [2u8; 16];
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| n.is_some());
		for blk in 0..16 {
			let at = raster(blk);
			let (bx, by) = (at % 4, at / 4);
			let a = if bx > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| Some(a.modes[3 + 4 * by]))
			};
			let b = if by > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| Some(b.modes[12 + bx]))
			};
			let predicted = intra::predicted4x4(a, b);
			let edges = Edges::block(blk, 1, neighbours);
			let (x, y) = (x0 + 4 * bx, 4 * by);
			let predictions = Predictions::new(&self.planes[0], x, y, edges);
			let samples = self.source(0, x, y).repeated();
			let mut best = (u32::MAX, 2);
			for (i, strip) in predictions.strips().iter().enumerate() {
				for (j, satd) in kernels::satd(&samples, strip).into_iter().enumerate() {
					let mode = (4 * i + j) as u8;
					if predictions.allows(mode) {
						let bits = if mode == predicted { 1 } else { 4 };
						best = best.min((satd + bits * self.step.lambda, mode));
					}
				}
			}
			let mode = best.1;
			cost += best.0;
			if cost > limit {
				return Ok(None);
			}
			modes[at] = mode;
			mb.rem_modes[blk] = remaining(mode, predicted);
			let plane = &mut self.planes[0];
			let start = self::at(plane, x, y);
			for row in 0..4 {
				let start = start + row * plane.stride;
				plane.data[start..start + 4].copy_from_slice(predictions.row(mode.into(), row));
			}
			let strip = &predictions.strips()[usize::from(mode) / 4];
			let levels = kernels::quantize(&samples, strip, &self.step.luma);
			self.luma4x4(mb, at, &levels, usize::from(mode) % 4, x, y)?;
		}
		Ok(Some(modes))
	}

	/// Codes the 4x4 luma block at (`x`, `y`), `at` in the macroblock's raster order, whose levels
	/// are block `b` of `levels`, DC included, as I_NxN and P_L0_16x16 both do.
	fn luma4x4(&mut self, mb: &mut Mb, at: usize, levels: &Levels, b: usize, x: usize, y: usize) -> Result<(), Error> {
		// `raster` is its own inverse.
		let blk = raster(at);
		mb.total[at] = levels.scan(b, 0, &mut mb.luma[blk]);
		if mb.total[at] > 0 {
			mb.cbp |= 1 << (blk / 4);
			add(&mut self.planes[0], x, y, &mb.luma[blk], self.step.qp, None)?;
		}
		Ok(())
	}

	/// Codes the luma of the macroblock at `x0` as Intra 16x16 with `mode`.
	fn intra16x16(&mut self, x0: usize, mode: u8, edges: Edges, mb: &mut Mb) -> Result<(), Error> {
		start(mb, Kind::I16x16(mode));
		intra::pred16x16(&mut self.planes[0], x0, 0, mode, edges)?;
		let mut coefficients = [0; 16];
		for row in 0..4 {
			let levels = self.quantize_luma(x0, row, &self.step.luma_ac);
			coefficients[4 * row..4 * row + 4].copy_from_slice(&levels.dc);
			for b in 0..4 {
				let at = 4 * row + b;
				mb.total[at] = levels.scan(b, 1, &mut mb.luma[raster(at)]);
			}
		}
		if mb.total[..16].iter().any(|&t| t > 0) {
			mb.cbp = 15;
		}
		mb.dc = quant_luma_dc(coefficients, self.step.qp);
		let mut dc = [0; 16];
		transform::luma_dc(&mb.dc, self.step.qp, FLAT_4X4[0], &mut dc)?;
		for (at, dc) in dc.into_iter().enumerate() {
			if dc == 0 && mb.total[at] == 0 {
				continue;
			}
			let (x, y) = (x0 + 4 * (at % 4), 4 * (at / 4));
			add(&mut self.planes[0], x, y, &mb.luma[raster(at)], self.step.qp, Some(dc))?;
		}
		Ok(())
	}

	/// Chooses the prediction of both chroma blocks at `x0` by their summed SATD, then codes and reconstructs
	/// their residuals.
	fn chroma(&mut self, x0: usize, edges: Edges, mb: &mut Mb) -> Result<(), Error> {
		let mut best = (u32::MAX, 0);
		for mode in 0..4 {
			let mut cost = self.weigh(self.bits.chroma_modes[usize::from(mode)]);
			for c in 1..3 {
				if intra::pred_chroma(&mut self.planes[c], x0, 0, mode, edges).is_err() {
					cost = u32::MAX;
					break;
				}
				let (src, pred) = (self.source(c, x0, 0), block(&self.planes[c], x0, 0));
				cost += kernels::satd(&src.quarters(), &pred.quarters()).iter().sum::<u32>();
			}
			best = best.min((cost, mode));
		}
		mb.chroma_mode = best.1;
		for c in 1..3 {
			intra::pred_chroma(&mut self.planes[c], x0, 0, mb.chroma_mode, edges)?;
		}
		self.chroma_residual(x0, mb)
	}

	/// The chroma blocks at `x0` of Cb or Cr, quantized from the prediction in the row.
	fn quantize_chroma(&self, x0: usize, c: usize, quant: &Quant) -> Levels {
		kernels::quantize(
			&self.source(1 + c, x0, 0).quarters(),
			&block(&self.planes[1 + c], x0, 0).quarters(),
			quant,
		)
	}

	/// Quantizes both chroma blocks at `x0` into `mb`, from their prediction in the row.
	fn quant_chroma(&self, x0: usize, mb: &mut Mb) {
		let qpc = chroma_qp(self.step.qp);
		let mut chroma = 0;
		let quant = if mb.kind.intra() {
			&self.step.chroma_ac
		} else {
			&self.step.inter_chroma
		};
		for c in 0..2 {
			let levels = self.quantize_chroma(x0, c, quant);
			for b in 0..4 {
				mb.total[16 + 4 * c + b] = levels.scan(b, 1, &mut mb.chroma_ac[c][b]);
			}
			if levels.coded != 0 {
				chroma = 2;
			}
			mb.chroma_dc[c] = quant_chroma_dc(levels.dc, qpc);
			if mb.chroma_dc[c] != [0; 4] {
				chroma = chroma.max(1);
			}
		}
		mb.cbp |= chroma << 4;
	}

	fn chroma_residual(&mut self, x0: usize, mb: &mut Mb) -> Result<(), Error> {
		self.quant_chroma(x0, mb);
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let qpc = chroma_qp(self.step.qp);
		for c in 0..2 {
			let plane = &mut self.planes[1 + c];
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, FLAT_4X4[0])?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let (x, y) = (x0 + 4 * (blk % 2), 4 * (blk / 2));
				add(plane, x, y, &mb.chroma_ac[c][blk], qpc, Some(dc))?;
			}
		}
		Ok(())
	}

	/// Codes macroblock `mx` as `I_PCM`, its source samples copied into the row.
	fn pcm(&mut self, mx: usize, mb: &mut Mb) {
		start(mb, Kind::Pcm);
		mb.total = [16; 24];
		let mut n = 0;
		for (index, size) in [(0, 16), (1, 8), (2, 8)] {
			for row in 0..size {
				let samples = &self.src.block(index, size * mx, size * self.y + row).data[..size];
				mb.pcm[n..n + size].copy_from_slice(samples);
				let plane = &mut self.planes[index];
				let start = at(plane, size * mx, row);
				plane.data[start..start + size].copy_from_slice(samples);
				n += size;
			}
		}
	}

	/// What macroblock `mx`, coded as `mb` with `prediction`, leaves.
	fn leave(&self, mx: usize, mb: &Mb, prediction: Prediction) -> Coded {
		let (mv, modes) = match prediction {
			Prediction::Inter(mvs) => (Some(mvs.map(|mv| mv.map(|v| v as i16))), [2; 16]),
			Prediction::Intra(modes) => (None, modes),
		};
		let ref_idx = match mb.kind {
			Kind::Inter16x16 => [mb.ref_idx[0][0]; 4],
			Kind::Inter16x8 => [mb.ref_idx[0][0], mb.ref_idx[0][0], mb.ref_idx[0][1], mb.ref_idx[0][1]],
			Kind::Inter8x16 => [mb.ref_idx[0][0], mb.ref_idx[0][1], mb.ref_idx[0][0], mb.ref_idx[0][1]],
			Kind::Inter8x8 { .. } => mb.ref_idx[0],
			_ => [0; 4],
		};
		debug_assert_eq!(mv.is_none(), mb.kind.intra());
		let [luma, cb, cr] = &*self.planes;
		let total = |at: usize| mb.total[at] as i8;
		Coded {
			mv,
			ref_idx,
			ref_tags: ref_idx.map(|index| {
				self.references
					.get(index as usize)
					.map_or(0, |reference| reference.picture.tag().saturating_add(1))
			}),
			modes,
			right: [3, 7, 11, 15, 17, 19, 21, 23].map(total),
			bottom: [12, 13, 14, 15, 18, 19, 22, 23].map(total),
			luma: luma.data[at(luma, 16 * mx, 15)..][..16].try_into().expect("a row"),
			chroma: [cb, cr].map(|plane| plane.data[at(plane, 8 * mx, 7)..][..8].try_into().expect("a row")),
			qp: cabac::codes_qp(mb).then_some(self.step.qp as u8),
			pcm: mb.kind == Kind::Pcm,
			transform_8x8: mb.transform_8x8,
			coded: (0..16).fold(0, |coded, blk| coded | u16::from(mb.total[blk] > 0) << blk),
			syntax: Neighbour::new(mb),
		}
	}
}

#[cfg(test)]
mod test;
