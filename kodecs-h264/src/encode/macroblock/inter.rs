//! One list 0 reference and one 16x16, two 16x8 or 8x16, or four 8x8 partitions per inter
//! macroblock. Two consecutive macroblocks have at most 8 vectors, under the least `MaxMvsPer2Mb`
//! (Table A-1), which smaller partitions would have to count towards.

use super::{Around, Coded, Coder, at, start};
use crate::decode::macroblock::{Kind, MVD_MAX, MVD_MIN, Mb};
use crate::decode::mc::PAD;
use crate::decode::picture::Picture;
use crate::decode::tables::chroma_qp;
use crate::encode::bits::{Bits, SCALE, ue};
use crate::encode::cabac::Neighbour;
use crate::encode::kernels::{self, Block};
use crate::encode::transform::quant_chroma_dc;
use crate::syntax::Error;

/// The furthest vector component in quarter samples (7.4.5.1), before the level's vertical limit.
const MAX_MV: i32 = 8192;

/// The residual worth looking for a better prediction of, in bits of the same cost: 6 for each 4x4 block
/// before scanning for a scroll, 8 before splitting. On the raw sources, less found nothing smaller.
const SCROLL_FLOOR: u32 = 6 * 16;
const SPLIT_FLOOR: u32 = 8 * 16;

/// How many bits cheaper the quadrants' own whole-sample vectors must predict before they are refined:
/// about two more vectors.
const SPLIT_BITS: u32 = 32;

type Mv = [i32; 2];

/// Each 8x8 quadrant's vector, in raster order.
type Quads = [Mv; 4];

/// How a macroblock is split into partitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
	Whole,
	/// Two 16x8 partitions.
	Wide,
	/// Two 8x16 partitions.
	Tall,
	Quarters,
}

impl Shape {
	/// The first quadrant of each partition.
	fn parts(self) -> &'static [usize] {
		match self {
			Self::Whole => &[0],
			Self::Wide => &[0, 2],
			Self::Tall => &[0, 1],
			Self::Quarters => &[0, 1, 2, 3],
		}
	}

	/// A partition's width and height.
	fn size(self) -> (usize, usize) {
		match self {
			Self::Whole => (16, 16),
			Self::Wide => (16, 8),
			Self::Tall => (8, 16),
			Self::Quarters => (8, 8),
		}
	}

	/// The bits of `mb_type`, and of each `sub_mb_type`.
	fn bits(self) -> u32 {
		match self {
			Self::Whole => ue(0),
			Self::Wide => ue(1),
			Self::Tall => ue(2),
			Self::Quarters => ue(3) + 4 * ue(0),
		}
	}

	fn kind(self) -> Kind {
		match self {
			Self::Whole => Kind::Inter16x16,
			Self::Wide => Kind::Inter16x8,
			Self::Tall => Kind::Inter8x16,
			Self::Quarters => Kind::Inter8x8 { ref0: false },
		}
	}
}

/// The place of quadrant `q` in its macroblock.
fn corner(q: usize) -> (usize, usize) {
	(8 * (q % 2), 8 * (q / 2))
}

/// The vectors a macroblock's partitions are predicted from (8.4.1.3), `None` where the neighbour is
/// intra predicted or unavailable, which predict alike with a single reference.
pub(super) struct Predictors {
	pub skip: Mv,
	/// The contexts of the first partition's `mvd`.
	contexts: [usize; 2],
	mvp: Mv,
	/// The blocks left of the macroblock's upper and lower halves.
	left: [Option<Mv>; 2],
	/// The blocks above its left and right halves.
	above: [Option<Mv>; 2],
	/// The block above and right of it, or where that is unavailable, above and left of it, then of
	/// its right half.
	corner: [Option<Mv>; 2],
}

/// The median of three neighbours' vectors, unless just one has any (8.4.1.3.1).
fn median(near: [Option<Mv>; 3]) -> Mv {
	match near {
		[Some(v), None, None] | [None, Some(v), None] | [None, None, Some(v)] => v,
		_ => {
			let [a, b, c] = near.map(Option::unwrap_or_default);
			std::array::from_fn(|i| c[i].clamp(a[i].min(b[i]), a[i].max(b[i])))
		}
	}
}

impl Predictors {
	pub fn new(around: &Around<'_, Coded>) -> Self {
		let of = |n: Option<&Coded>, q: usize| n.and_then(|n| n.mv).map(|mv| mv[q].map(i32::from));
		let left = [1, 3].map(|q| of(around.a, q));
		let above = [2, 3].map(|q| of(around.b, q));
		let corner = match around.c {
			Some(_) => [of(around.c, 2); 2],
			None => [of(around.d, 3), above[0]],
		};
		let mvp = median([left[0], above[0], corner[0]]);
		// P_Skip (8.4.1.1) uses zero at the top or left edge, or beside a
		// stationary inter neighbour. An intra neighbour does not count as still.
		let still = around.a.is_none() || around.b.is_none() || [left[0], above[0]].contains(&Some([0, 0]));
		Self {
			contexts: Neighbour::first_mvd([around.a, around.b].map(|n| n.map(|n| &n.syntax))),
			skip: if still { [0, 0] } else { mvp },
			mvp,
			left,
			above,
			corner,
		}
	}

	/// The prediction of the partition of `shape` whose first quadrant is `q`, after those before it in
	/// `mvs`.
	fn part(&self, shape: Shape, q: usize, mvs: &Quads) -> Mv {
		let Self {
			left, above, corner, ..
		} = *self;
		let done = |q: usize| Some(mvs[q]);
		match (shape, q) {
			(Shape::Whole, _) => self.mvp,
			(Shape::Wide, 0) => above[0].unwrap_or(self.mvp),
			(Shape::Wide, _) => left[1].unwrap_or_else(|| median([None, done(0), left[0]])),
			(Shape::Tall, 0) => left[0].unwrap_or_else(|| median([None, above[0], above[1]])),
			(Shape::Tall, _) => corner[1].unwrap_or_else(|| median([done(0), above[1], None])),
			(Shape::Quarters, 0) => median([left[0], above[0], above[1]]),
			(Shape::Quarters, 1) => median([done(0), above[1], corner[1]]),
			(Shape::Quarters, 2) => median([left[1], done(0), done(1)]),
			(Shape::Quarters, _) => median([done(2), done(1), done(0)]),
		}
	}
}

pub(super) struct Candidate<'a> {
	reference: &'a Picture,
	pub cost: u32,
	pub mvs: Quads,
	shape: Shape,
	predictors: Predictors,
	/// Each quadrant's whole-sample vector and SAD.
	quads: [(u32, Mv); 4],
	/// The whole's cost by SAD at its best whole-sample vector.
	sad: u32,
}

/// Keeps `mv` in `best` if its `cost`, where it has one, is lower.
fn keep(best: &mut (u32, Mv), mv: Mv, cost: Option<u32>) {
	if let Some(cost) = cost
		&& cost < best.0
	{
		*best = (cost, mv);
	}
}

/// Moves `best` to the cheapest of the vectors `step` left, right, above, and below it, up to
/// `steps` times, while that lowers its cost. `cost` also takes the cost to beat, past which its own
/// may be any that isn't lower.
fn descend(best: &mut (u32, Mv), step: i32, steps: usize, mut cost: impl FnMut(Mv, u32) -> Option<u32>) {
	let mut last = None;
	for _ in 0..steps {
		let from @ [x, y] = best.1;
		for mv in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
			// The vector it just left already lost to this one.
			if Some(mv) != last {
				keep(best, mv, cost(mv, best.0));
			}
		}
		if best.1 == from {
			break;
		}
		last = Some(from);
	}
}

/// The vectors a stream can code.
#[derive(Clone, Copy)]
struct Range<'a> {
	/// The level's limit on each component.
	max: Mv,
	/// The weight of a bit.
	lambda: u32,
	bits: &'a Bits,
	/// The contexts of `mvd`'s first bins, which the macroblock's first partition's stand in for.
	contexts: [usize; 2],
}

impl Range<'_> {
	/// The cost of `mv`'s bits predicted from `mvp`, or `None` where the level or `mvd` can't code it.
	fn cost(self, mv: Mv, mvp: Mv) -> Option<u32> {
		let coded = (0..2)
			.all(|i| (-self.max[i]..self.max[i]).contains(&mv[i]) && (MVD_MIN..=MVD_MAX).contains(&(mv[i] - mvp[i])));
		let bits = |i: usize| self.bits.mvd(i, self.contexts[i], mv[i].abs_diff(mvp[i]));
		coded.then(|| self.lambda * (bits(0) + bits(1)) / SCALE)
	}
}

impl<'a> Coder<'a> {
	fn range(&self, contexts: [usize; 2]) -> Range<'a> {
		Range {
			max: [MAX_MV, self.max_vmv],
			lambda: self.lambda,
			bits: self.bits,
			contexts,
		}
	}

	/// The prediction of the `size` luma block at (`x`, `y`) of the row, in `scratch` unless the
	/// reference's samples hold it.
	fn luma<'b>(
		&self,
		(x, y): (usize, usize),
		size: (usize, usize),
		reference: &'b Picture,
		mv: Mv,
		scratch: &'b mut [u8; 256],
	) -> Block<'b>
	where
		'a: 'b,
	{
		let at = (x, 16 * self.y + y);
		self.halves.block(&reference.planes[0], at, size, mv, scratch)
	}
}

impl Coder<'_> {
	/// Predicts the `size` luma block at (`x`, `y`) of the row.
	fn predict_luma(&mut self, (x, y): (usize, usize), size: (usize, usize), reference: &Picture, mv: Mv) {
		let dst = &mut self.planes[0];
		let start = at(dst, x, y);
		let place = (x, 16 * self.y + y);
		self.halves.predict(
			&reference.planes[0],
			place,
			size,
			mv,
			&mut dst.data[start..],
			dst.stride,
		);
	}

	/// Predicts the chroma of the `w` by `h` luma block at (`x`, `y`) of the row.
	fn predict_chroma(&mut self, (x, y): (usize, usize), (w, h): (usize, usize), reference: &Picture, mv: Mv) {
		// The chroma vector is in eighths of a sample. The kernel repeats the edges of the padded plane, which
		// repeat the picture's.
		let place = |at: usize, v: i32| (at / 2 + PAD) as i32 + (v >> 3);
		let [across, down] = mv.map(|v| (v & 7) as u8);
		for c in 1..3 {
			let dst = &mut self.planes[c];
			let start = at(dst, x / 2, y / 2);
			let src = &reference.planes[c];
			let done = crate::api::chroma_clamped(
				&mut dst.data[start..],
				dst.stride,
				&src.data,
				src.stride,
				src.height + 2 * PAD,
				place(x, mv[0]),
				place(16 * self.y + y, mv[1]),
				[w / 2, h / 2],
				across,
				down,
			);
			assert!(done, "invalid chroma block");
		}
	}

	/// Whether the macroblock at `x` with the vector `mv` has no residual, whose prediction, already in
	/// the row, is then the reconstruction. Stops at the first row of luma blocks with a nonzero
	/// level, leaving the luma's prediction.
	pub(super) fn probe_skip(&mut self, x: usize, reference: &Picture, mv: Mv) -> bool {
		self.predict_luma((x, 0), (16, 16), reference, mv);
		if (0..4).any(|row| self.quantize_luma(x, row, &self.inter).coded != 0) {
			return false;
		}
		self.predict_chroma((x, 0), (16, 16), reference, mv);
		(0..2).all(|c| {
			let levels = self.quantize_chroma(x / 2, c, &self.inter_chroma);
			levels.coded == 0 && quant_chroma_dc(levels.dc, chroma_qp(self.qp)) == [0; 4]
		})
	}

	/// Search in quarter-sample units, after [`probe_skip`](Self::probe_skip) of the predictors' skip
	/// vector. The predictors, rounded to whole samples, and the frame's estimated motion lead a small
	/// diamond by SAD straight from the reference, and where that finds no match in a rendered frame, a
	/// scan for a scroll. Then its best competes by SATD with the unrounded predictor, before half and
	/// quarter-sample refinement.
	pub(super) fn search<'a>(&self, x: usize, reference: &'a Picture, predictors: Predictors) -> Candidate<'a> {
		// The skip vector's prediction is still in the row.
		let skip = self.satd16(x, u32::MAX);
		let y = 16 * self.y;
		let Predictors { mvp, .. } = predictors;
		let plane = &reference.planes[0];
		let addr = y / 16 * (plane.width / 16) + x / 16;
		let temporal = reference.motion.mv[addr][0][0].map(i32::from);
		let range = self.range(predictors.contexts);

		let src = self.src.block(0, x, y);
		// The whole-sample vectors whose block stays within the reference's padding, past which
		// every sample repeats the padding's.
		let padded = [(x, plane.width), (y, plane.height)].map(|(at, size)| {
			let (at, size, pad) = (at as i32, size as i32, PAD as i32);
			(4 * (-pad - at), 4 * (size + pad - 16 - at))
		});
		// The least SAD of each quadrant at any vector tried for the whole.
		let mut quads = [(u32::MAX, [0, 0]); 4];
		let mut sad = |mv: Mv| {
			if (0..2).any(|i| mv[i] < padded[i].0 || mv[i] > padded[i].1) {
				return None;
			}
			let bits = range.cost(mv, mvp)?;
			let start =
				at(plane, x, y) as isize + (mv[1] >> 2) as isize * plane.stride as isize + (mv[0] >> 2) as isize;
			let pred = Block {
				data: &plane.data[start as usize..],
				stride: plane.stride,
			};
			let sads = kernels::sads(src, pred);
			for (best, sad) in quads.iter_mut().zip(sads) {
				keep(best, mv, Some(sad));
			}
			Some(sads.iter().sum::<u32>() + bits)
		};
		let mut best = (u32::MAX, [0, 0]);
		let near = [predictors.left[0], predictors.above[0], predictors.corner[0]].map(Option::unwrap_or_default);
		let estimate = self.src.motion.get(addr).map_or(mvp, |mv| mv.map(|v| 4 * v));
		let seeds = [mvp, near[0], near[1], near[2], temporal, [0, 0], estimate]
			.map(|v| std::array::from_fn(|i| ((v[i] + 2) & !3).min(range.max[i] - 4).clamp(padded[i].0, padded[i].1)));
		for (i, &mv) in seeds.iter().enumerate() {
			if !seeds[..i].contains(&mv) {
				keep(&mut best, mv, sad(mv));
			}
		}
		descend(&mut best, 4, 16, |mv, _| sad(mv));
		let deviation = src.deviation();
		// Where the search leaves half of what predicting the block's mean would, look for a scroll. A
		// flat block has nothing to look for. A scroll matches far better than any local vector. A
		// slightly better match far off instead costs the vectors predicted from it more than it saves.
		let far = best.0 / 8 * 5;
		if let Some(scroll) = self.scroll
			&& best.0.min(deviation) > SCROLL_FLOOR * self.lambda
			&& best.0 > deviation / 2
			&& let Some((bound, mv)) = scroll.nearest(plane, src, (x, y))
			&& bound < far
			&& let mv = mv.map(|v| 4 * v)
			&& let Some(cost) = sad(mv)
			&& cost < far
		{
			best = (cost, mv);
			descend(&mut best, 4, 16, |mv, _| sad(mv));
		}

		let whole = best;
		let mut scratch = [0; 256];
		let mut satd = |mv: Mv, limit: u32| {
			let bits = range.cost(mv, mvp)?;
			let pred = self.luma((x, 0), (16, 16), reference, mv, &mut scratch);
			Some(kernels::satd16(src, pred, limit.saturating_sub(bits)) + bits)
		};
		best = (u32::MAX, [0, 0]);
		keep(&mut best, whole.1, satd(whole.1, u32::MAX));
		if mvp != whole.1 {
			let cost = if mvp == predictors.skip {
				range.cost(mvp, mvp).map(|bits| skip + bits)
			} else {
				satd(mvp, best.0)
			};
			keep(&mut best, mvp, cost);
		}
		// A vector that predicts worse than the block's mean isn't its motion, but the reference's noise
		// can add two levels a sample to one that is.
		if whole.0 / 2 <= deviation + 256 {
			descend(&mut best, 2, 2, &mut satd);
			descend(&mut best, 1, 1, &mut satd);
		}
		let (cost, mv) = best;
		Candidate {
			reference,
			cost,
			mvs: [mv; 4],
			shape: Shape::Whole,
			predictors,
			quads,
			sad: whole.0,
		}
	}

	/// Splits `candidate` into partitions where that costs less. Each quadrant looks around the whole's
	/// vector and the best the whole's search tried for it, then pairs of them share one's vector.
	pub(super) fn split(&self, x: usize, candidate: &mut Candidate<'_>) {
		let split: u32 = candidate.quads.iter().map(|q| q.0).sum();
		if split + SPLIT_BITS * self.lambda >= candidate.sad || candidate.cost <= SPLIT_FLOOR * self.lambda {
			return;
		}
		let starts = candidate.quads.map(|q| q.1);
		let range = self.range(candidate.predictors.contexts);
		let reference = candidate.reference;
		let whole = candidate.mvs[0];
		// Each quadrant's vector, and its SATD there.
		let mut mvs = [[0; 2]; 4];
		let mut costs = [0; 4];
		let mut scratch = [0; 256];
		let mut satd = |q: usize, mv: Mv| {
			let (dx, dy) = corner(q);
			let pred = self.luma((x + dx, dy), (8, 8), reference, mv, &mut scratch);
			kernels::satd8(self.source(0, x + dx, dy), pred)
		};
		let mut total = range.lambda * (Shape::Quarters.bits() - Shape::Whole.bits());
		for q in 0..4 {
			let mvp = candidate.predictors.part(Shape::Quarters, q, &mvs);
			let mut cost = |mv: Mv| Some(range.cost(mv, mvp)? + satd(q, mv));
			let mut best = (u32::MAX, whole);
			let seeds = [whole, starts[q], mvp];
			for (i, &mv) in seeds.iter().enumerate() {
				if !seeds[..i].contains(&mv) {
					keep(&mut best, mv, cost(mv));
				}
			}
			// The whole's vector is already refined.
			if best.1 != whole {
				descend(&mut best, 2, 1, |mv, _| cost(mv));
			}
			descend(&mut best, 1, 1, |mv, _| cost(mv));
			mvs[q] = best.1;
			costs[q] = best.0 - range.cost(best.1, mvp).expect("the predictor costs, so the best does");
			total += best.0;
		}
		if total < candidate.cost {
			(candidate.cost, candidate.mvs, candidate.shape) = (total, mvs, Shape::Quarters);
		}
		for (shape, pairs) in [(Shape::Wide, [[0, 1], [2, 3]]), (Shape::Tall, [[0, 2], [1, 3]])] {
			let mut merged = mvs;
			let mut total = range.lambda * (shape.bits() - Shape::Whole.bits());
			for pair @ [a, b] in pairs {
				let mvp = candidate.predictors.part(shape, a, &merged);
				let mut best = (u32::MAX, [0, 0]);
				for (from, to) in [(a, b), (b, a)] {
					let mv = mvs[from];
					if let Some(bits) = range.cost(mv, mvp) {
						let other = if mvs[to] == mv { costs[to] } else { satd(to, mv) };
						keep(&mut best, mv, Some(costs[from] + other + bits));
					}
				}
				total = best.0.saturating_add(total);
				for q in pair {
					merged[q] = best.1;
				}
			}
			if total < candidate.cost {
				(candidate.cost, candidate.mvs, candidate.shape) = (total, merged, shape);
			}
		}
	}

	/// Rebuild the winning prediction after trying intra modes, then code its residual.
	pub(super) fn inter(&mut self, x0: usize, candidate: &Candidate<'_>, mb: &mut Mb) -> Result<(), Error> {
		let Candidate {
			reference,
			mvs,
			shape,
			ref predictors,
			..
		} = *candidate;
		start(mb, shape.kind());
		for (i, &q) in shape.parts().iter().enumerate() {
			let ((dx, dy), mv, mvp) = (corner(q), mvs[q], predictors.part(shape, q, &mvs));
			self.predict_luma((x0 + dx, dy), shape.size(), reference, mv);
			self.predict_chroma((x0 + dx, dy), shape.size(), reference, mv);
			mb.mvd[0][i][0] = [mv[0] - mvp[0], mv[1] - mvp[1]];
		}
		for row in 0..4 {
			let levels = self.quantize_luma(x0, row, &self.inter);
			for b in 0..4 {
				self.luma4x4(mb, 4 * row + b, &levels, b, x0 + 4 * b, 4 * row)?;
			}
		}
		self.chroma_residual(x0 / 2, mb)
	}
}
