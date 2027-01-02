//! One list 0 reference and one 16x16, two 16x8 or 8x16, or four 8x8 partitions per inter
//! macroblock. Two consecutive macroblocks have at most 8 vectors, under the least `MaxMvsPer2Mb`
//! (Table A-1), which smaller partitions would have to count towards.

use super::{Around, Coded, Coder, at, block, start};
use crate::decode::macroblock::{Kind, MVD_MAX, MVD_MIN, Mb};
use crate::decode::mc::PAD;
use crate::decode::picture::Picture;
use crate::decode::tables::chroma_qp;
use crate::encode::bits::{Bits, SCALE, ue};
use crate::encode::cabac::Neighbour;
use crate::encode::halves::Halves;
use crate::encode::kernels::{self, Block};
use crate::encode::transform::quant_chroma_dc;
use crate::syntax::Error;

/// The furthest vector component in quarter samples (7.4.5.1), before the level's vertical limit.
const MAX_MV: i32 = 8192;

/// The residual worth looking for a better prediction of, in bits of the same cost: 6 for each 4x4 block
/// before scanning for a scroll, 8 before splitting. On the raw sources, less found nothing smaller.
pub(super) const SCROLL_FLOOR: u32 = 6 * 16;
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

/// A neighboring block's reference and vector, or `None` where it is intra predicted or unavailable.
type Near = Option<(u8, Mv)>;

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

/// The vectors a macroblock's partitions are predicted from (8.4.1.3).
pub(super) struct Predictors {
	pub skip: Mv,
	/// The contexts of the first partition's `mvd`.
	contexts: [usize; 2],
	mvp: Mv,
	reference: u8,
	legacy: bool,
	/// The blocks left of the macroblock's upper and lower halves.
	left: [Near; 2],
	/// The blocks above its left and right halves.
	above: [Near; 2],
	/// The block above and right of it, or where that is unavailable, above and left of it, then of
	/// its right half.
	corner: [Near; 2],
}

impl Predictors {
	pub(super) fn new(around: &Around<'_, Coded>, reference: u8, legacy: bool) -> Self {
		let of = |n: Option<&Coded>, q: usize| {
			n.and_then(|n| {
				n.mv.map(|mv| (n.ref_idx[q], mv[q].map(i32::from)))
					.or_else(|| (!legacy).then_some((u8::MAX, [0, 0])))
			})
		};
		let left = [1, 3].map(|q| of(around.a, q));
		let above = [2, 3].map(|q| of(around.b, q));
		let corner = match around.c {
			Some(_) => [of(around.c, 2); 2],
			None => [of(around.d, 3), above[0]],
		};
		let mvp = if legacy {
			median([left[0], above[0], corner[0]].map(|near| near.map(|(_, mv)| mv)))
		} else {
			Self::predict([left[0], above[0], corner[0]], reference, None)
		};
		// P_Skip (8.4.1.1) uses zero at the top or left edge, or beside a
		// stationary inter neighbour. An intra neighbour does not count as still.
		let still = around.a.is_none()
			|| around.b.is_none()
			|| [left[0], above[0]]
				.iter()
				.any(|near| near.is_some_and(|(reference, mv)| reference == 0 && mv == [0, 0]));
		Self {
			contexts: Neighbour::first_mvd([around.a, around.b].map(|n| n.map(|n| &n.syntax))),
			skip: if still { [0, 0] } else { mvp },
			mvp,
			reference,
			legacy,
			left,
			above,
			corner,
		}
	}

	/// CABAC's first reference bin uses the partitions touching the top-left
	/// corner of quadrant `q`. All partitions here search the same reference.
	fn ref_inc(&self, q: usize) -> usize {
		// Intra neighbours carry the sentinel u8::MAX for motion prediction.
		let positive = |near: Near| near.is_some_and(|(index, _)| index != 0 && index != u8::MAX);
		let left = if q.is_multiple_of(2) {
			positive(self.left[q / 2])
		} else {
			self.reference != 0
		};
		let above = if q < 2 {
			positive(self.above[q])
		} else {
			self.reference != 0
		};
		usize::from(left) + 2 * usize::from(above)
	}

	/// The decoder's spatial predictor, retaining non-matching neighbors for its fallback rules.
	fn predict(near: [Near; 3], reference: u8, directional: Option<usize>) -> Mv {
		if let Some(index) = directional
			&& near[index].is_some_and(|(r, _)| r == reference)
		{
			return near[index].unwrap().1;
		}
		if near[1].is_none() && near[2].is_none() {
			return near[0].map_or([0, 0], |(_, mv)| mv);
		}
		let matching = near.map(|near| near.filter(|(r, _)| *r == reference).map(|(_, mv)| mv));
		match matching {
			[Some(mv), None, None] | [None, Some(mv), None] | [None, None, Some(mv)] => mv,
			_ => {
				let values = near.map(|near| near.map_or([0, 0], |(_, mv)| mv));
				std::array::from_fn(|i| {
					values[2][i].clamp(values[0][i].min(values[1][i]), values[0][i].max(values[1][i]))
				})
			}
		}
	}

	fn own(shape: Shape, current: usize, q: usize, mvs: &Quads, reference: u8) -> Near {
		let parts = shape.parts();
		let done = |q: usize| {
			parts
				.iter()
				.position(|&part| part == q)
				.is_some_and(|part| part < current)
		};
		done(q).then_some((reference, mvs[q]))
	}

	fn near(&self, shape: Shape, current: usize, mvs: &Quads) -> ([Near; 3], Option<usize>) {
		let q = shape.parts()[current];
		let (x, y, w) = match shape {
			Shape::Whole => (0, 0, 4),
			Shape::Wide => (0, 2 * current, 4),
			Shape::Tall => (2 * current, 0, 2),
			Shape::Quarters => (2 * (q % 2), 2 * (q / 2), 2),
		};
		let own = |x: usize, y: usize| Self::own(shape, current, x / 2 + 2 * (y / 2), mvs, self.reference);
		let a = if x == 0 { self.left[y / 2] } else { own(x - 1, y) };
		let b = if y == 0 { self.above[x / 2] } else { own(x, y - 1) };
		let right = x + w;
		let c = if y == 0 {
			if right < 4 {
				self.above[right / 2]
			} else {
				if x == 0 { self.corner[0] } else { self.corner[1] }
			}
		} else if right < 4 {
			own(right, y - 1)
		} else {
			None
		};
		let c = if c.is_some() {
			c
		} else if x == 0 && y == 0 {
			self.corner[0]
		} else if x == 0 {
			self.left[y / 2 - 1]
		} else if y == 0 {
			self.above[x / 2 - 1]
		} else {
			own(x - 1, y - 1)
		};
		let directional = match shape {
			Shape::Wide if current == 0 => Some(1),
			Shape::Wide => Some(0),
			Shape::Tall if current == 0 => Some(0),
			Shape::Tall => Some(2),
			_ => None,
		};
		([a, b, c], directional)
	}

	/// The prediction of the partition of `shape` whose first quadrant is `q`, after those before it in
	/// `mvs`.
	fn part(&self, shape: Shape, q: usize, mvs: &Quads) -> Mv {
		if self.legacy {
			let left = self.left.map(|near| near.map(|(_, mv)| mv));
			let above = self.above.map(|near| near.map(|(_, mv)| mv));
			let corner = self.corner.map(|near| near.map(|(_, mv)| mv));
			let done = |q| Some(mvs[q]);
			return match (shape, q) {
				(Shape::Whole, _) => self.mvp,
				(Shape::Wide, 0) => above[0].unwrap_or(self.mvp),
				(Shape::Wide, _) => left[1].unwrap_or_else(|| median([None, done(0), left[0]])),
				(Shape::Tall, 0) => left[0].unwrap_or_else(|| median([None, above[0], above[1]])),
				(Shape::Tall, _) => corner[1].unwrap_or_else(|| median([done(0), above[1], None])),
				(Shape::Quarters, 0) => median([left[0], above[0], above[1]]),
				(Shape::Quarters, 1) => median([done(0), above[1], corner[1]]),
				(Shape::Quarters, 2) => median([left[1], done(0), done(1)]),
				(Shape::Quarters, _) => median([done(2), done(1), done(0)]),
			};
		}
		let current = shape
			.parts()
			.iter()
			.position(|&part| part == q)
			.expect("partition quadrant");
		let (near, directional) = self.near(shape, current, mvs);
		Self::predict(near, self.reference, directional)
	}
}

pub(super) struct Candidate<'a> {
	reference: &'a Picture,
	halves: &'a Halves,
	ref_idx: u8,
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
/// `steps` times, while that lowers its cost.
fn descend(best: &mut (u32, Mv), step: i32, steps: usize, mut cost: impl FnMut(Mv) -> Option<u32>) {
	let mut last = None;
	for _ in 0..steps {
		let from @ [x, y] = best.1;
		for mv in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
			// The vector it just left already lost to this one.
			if Some(mv) != last {
				keep(best, mv, cost(mv));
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
	/// The partition's reference is fixed throughout its vector search.
	ref_bits: u32,
}

impl Range<'_> {
	/// The cost of `mv`'s bits predicted from `mvp`, or `None` where the level or `mvd` can't code it.
	fn cost(self, mv: Mv, mvp: Mv) -> Option<u32> {
		let coded = (0..2)
			.all(|i| (-self.max[i]..self.max[i]).contains(&mv[i]) && (MVD_MIN..=MVD_MAX).contains(&(mv[i] - mvp[i])));
		let bits = |i: usize| self.bits.mvd(i, self.contexts[i], mv[i].abs_diff(mvp[i]));
		coded.then(|| self.lambda * (bits(0) + bits(1) + self.ref_bits) / SCALE)
	}
}

impl<'a> Coder<'a> {
	fn range(&self, predictors: &Predictors, q: usize) -> Range<'a> {
		Range {
			max: [MAX_MV, self.max_vmv],
			lambda: self.step.lambda,
			bits: self.bits,
			contexts: predictors.contexts,
			ref_bits: if predictors.legacy {
				0
			} else {
				self.bits.reference[usize::from(predictors.reference)][predictors.ref_inc(q)]
			},
		}
	}

	/// The prediction of the `size` luma block at (`x`, `y`) of the row, in `scratch` unless the
	/// reference's samples hold it.
	fn luma<'b>(
		&self,
		(x, y): (usize, usize),
		size: (usize, usize),
		reference: &'b Picture,
		halves: &'b Halves,
		mv: Mv,
		scratch: &'b mut [u8; 256],
	) -> Block<'b>
	where
		'a: 'b,
	{
		let at = (x, 16 * self.y + y);
		halves.block(&reference.planes[0], at, size, mv, scratch)
	}
}

impl Coder<'_> {
	/// Predicts the `size` luma block at (`x`, `y`) of the row.
	fn predict_luma(
		&mut self,
		(x, y): (usize, usize),
		size: (usize, usize),
		reference: &Picture,
		halves: &Halves,
		mv: Mv,
	) {
		let dst = &mut self.planes[0];
		let start = at(dst, x, y);
		let place = (x, 16 * self.y + y);
		halves.predict(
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
	pub(super) fn probe_skip(&mut self, x: usize, reference: &Picture, halves: &Halves, mv: Mv) -> bool {
		self.predict_luma((x, 0), (16, 16), reference, halves, mv);
		// A still rendered region often matches the prediction exactly. Zero
		// residual stays zero through both transforms and every quantizer.
		let exact = self.src.rendered && kernels::sads(self.source(0, x, 0), block(&self.planes[0], x, 0)) == [0; 4];
		if !exact && (0..4).any(|row| self.quantize_luma(x, row, &self.step.inter).coded != 0) {
			return false;
		}
		self.predict_chroma((x, 0), (16, 16), reference, mv);
		(0..2).all(|c| {
			if self.src.rendered {
				let src = self.source(1 + c, x / 2, 0);
				let pred = block(&self.planes[1 + c], x / 2, 0);
				if (0..8).all(|y| src.row::<8>(y) == pred.row::<8>(y)) {
					return true;
				}
			}
			let levels = self.quantize_chroma(x / 2, c, &self.step.inter_chroma);
			levels.coded == 0 && quant_chroma_dc(levels.dc, chroma_qp(self.step.qp)) == [0; 4]
		})
	}

	/// Search in quarter-sample units, after [`probe_skip`](Self::probe_skip) of the predictors' skip
	/// vector. The predictors, rounded to whole samples, and the frame's estimated motion lead a small
	/// diamond by SAD straight from the reference, and where that finds no match in a rendered frame, a
	/// scan for a scroll. Then its best competes by SATD with the unrounded predictor, before half and
	/// quarter-sample refinement.
	pub(super) fn search<'a>(
		&self,
		x: usize,
		reference: &'a Picture,
		halves: &'a Halves,
		ref_idx: u8,
		predictors: Predictors,
	) -> Candidate<'a> {
		let y = 16 * self.y;
		let Predictors { mvp, .. } = predictors;
		let plane = &reference.planes[0];
		let addr = y / 16 * (plane.width / 16) + x / 16;
		let temporal = reference.motion.mv[addr][0][0].map(i32::from);
		let range = self.range(&predictors, 0);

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
		let near = [predictors.left[0], predictors.above[0], predictors.corner[0]]
			.map(|near| near.map_or([0, 0], |(_, mv)| mv));
		let estimate = self.src.motion.get(addr).map_or(mvp, |mv| mv.map(|v| 4 * v));
		let seeds = [mvp, near[0], near[1], near[2], temporal, [0, 0], estimate]
			.map(|v| std::array::from_fn(|i| ((v[i] + 2) & !3).min(range.max[i] - 4).clamp(padded[i].0, padded[i].1)));
		for (i, &mv) in seeds.iter().enumerate() {
			if !seeds[..i].contains(&mv) {
				keep(&mut best, mv, sad(mv));
			}
		}
		descend(&mut best, 4, 16, &mut sad);
		let deviation = src.deviation();
		// Where the search leaves half of what predicting the block's mean would, look for a scroll. A
		// flat block has nothing to look for. A scroll matches far better than any local vector. A
		// slightly better match far off instead costs the vectors predicted from it more than it saves.
		let far = best.0 / 8 * 5;
		if let Some(scroll) = self
			.references
			.get(usize::from(ref_idx))
			.map(|reference| &reference.scroll)
			&& self.src.rendered
			&& best.0.min(deviation) > SCROLL_FLOOR * self.step.lambda
			&& best.0 > deviation / 2
			&& let Some((bound, mv)) = scroll.nearest(plane, src, (x, y))
			&& bound < far
			&& let mv = mv.map(|v| 4 * v)
			&& let Some(cost) = sad(mv)
			&& cost < far
		{
			best = (cost, mv);
			descend(&mut best, 4, 16, &mut sad);
		}

		let whole = best;
		let mut scratch = [0; 256];
		let mut satd = |mv: Mv| {
			let bits = range.cost(mv, mvp)?;
			let pred = self.luma((x, 0), (16, 16), reference, halves, mv, &mut scratch);
			Some(kernels::satd16(src, pred) + bits)
		};
		best = (u32::MAX, [0, 0]);
		keep(&mut best, whole.1, satd(whole.1));
		if mvp != whole.1 {
			let cost = if ref_idx == 0 && mvp == predictors.skip {
				// Only reference zero can reuse the skip prediction left in the row.
				range.cost(mvp, mvp).map(|bits| self.satd16(x) + bits)
			} else {
				satd(mvp)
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
			halves,
			ref_idx,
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
		if split + SPLIT_BITS * self.step.lambda >= candidate.sad || candidate.cost <= SPLIT_FLOOR * self.step.lambda {
			return;
		}
		let starts = candidate.quads.map(|q| q.1);
		let reference = candidate.reference;
		let halves = candidate.halves;
		let whole = candidate.mvs[0];
		// Each quadrant's vector, and its SATD there.
		let mut mvs = [[0; 2]; 4];
		let mut costs = [0; 4];
		let mut scratch = [0; 256];
		let mut satd = |q: usize, mv: Mv| {
			let (dx, dy) = corner(q);
			let pred = self.luma((x + dx, dy), (8, 8), reference, halves, mv, &mut scratch);
			kernels::satd8(self.source(0, x + dx, dy), pred)
		};
		let mut total = self.step.lambda * (Shape::Quarters.bits() - Shape::Whole.bits());
		for q in 0..4 {
			let mvp = candidate.predictors.part(Shape::Quarters, q, &mvs);
			let range = self.range(&candidate.predictors, q);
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
				descend(&mut best, 2, 1, &mut cost);
			}
			descend(&mut best, 1, 1, &mut cost);
			mvs[q] = best.1;
			costs[q] = best.0 - range.cost(best.1, mvp).expect("the predictor costs, so the best does");
			total += best.0;
		}
		if total < candidate.cost {
			(candidate.cost, candidate.mvs, candidate.shape) = (total, mvs, Shape::Quarters);
		}
		for (shape, pairs) in [(Shape::Wide, [[0, 1], [2, 3]]), (Shape::Tall, [[0, 2], [1, 3]])] {
			let mut merged = mvs;
			let mut total = self.step.lambda * (shape.bits() - Shape::Whole.bits());
			for pair @ [a, b] in pairs {
				let mvp = candidate.predictors.part(shape, a, &merged);
				let range = self.range(&candidate.predictors, a);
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
			self.predict_luma((x0 + dx, dy), shape.size(), reference, candidate.halves, mv);
			self.predict_chroma((x0 + dx, dy), shape.size(), reference, mv);
			mb.mvd[0][i][0] = [mv[0] - mvp[0], mv[1] - mvp[1]];
			mb.ref_idx[0][i] = candidate.ref_idx;
		}
		if self.high {
			self.inter_luma(x0, mb)?;
		} else {
			self.inter_luma4(x0, mb)?;
		}
		self.chroma_residual(x0 / 2, mb)?;
		// Leaving out a residual that isn't worth its bits can leave what a skipped macroblock is.
		if self.high && mb.cbp == 0 && shape == Shape::Whole && candidate.ref_idx == 0 && mvs[0] == predictors.skip {
			start(mb, Kind::Skip);
		}
		Ok(())
	}

	/// Codes the luma of the inter macroblock at `x0` from its prediction in the row, by 4x4 transforms.
	pub(super) fn inter_luma4(&mut self, x0: usize, mb: &mut Mb) -> Result<(), Error> {
		for row in 0..4 {
			let levels = self.quantize_luma(x0, row, &self.step.inter);
			for b in 0..4 {
				self.luma4x4(mb, 4 * row + b, &levels, b, x0 + 4 * b, 4 * row)?;
			}
		}
		Ok(())
	}
}
