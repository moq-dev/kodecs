//! One list 0 reference and one 16x16 partition per inter macroblock.

use super::{Around, Coder, at, ue_bits};
use crate::decode::macroblock::{Kind, MVD_MAX, MVD_MIN, Mb};
use crate::decode::mc::{self, PAD};
use crate::decode::picture::{Motion, Picture};
use crate::decode::slice::inter::chroma_padded;
use crate::encode::kernels::Block;
use crate::syntax::Error;

type Mv = [i32; 2];

pub(super) struct Predictors {
	pub skip: Mv,
	mvp: Mv,
	spatial: [Mv; 3],
}

impl Predictors {
	/// 8.4.1.3 for a single reference. Each neighbour has just one vector.
	pub fn new(motion: &Motion, around: &Around) -> Self {
		let neighbours = [around.a, around.b, around.c.or(around.d)];
		let vectors = neighbours.map(|n| {
			n.filter(|&n| !motion.intra[n])
				.map(|n| motion.mv[n][0][0].map(i32::from))
		});
		let spatial = vectors.map(Option::unwrap_or_default);
		let mvp = match vectors {
			[Some(v), None, None] | [None, Some(v), None] | [None, None, Some(v)] => v,
			_ => std::array::from_fn(|i| {
				let [a, b, c] = spatial.map(|v| v[i]);
				c.clamp(a.min(b), a.max(b))
			}),
		};
		// P_Skip (8.4.1.1) uses zero at the top or left edge, or beside a
		// stationary inter neighbour. An intra neighbour does not count as still.
		let still = around.a.is_none() || around.b.is_none() || vectors[..2].contains(&Some([0, 0]));
		Self {
			skip: if still { [0, 0] } else { mvp },
			mvp,
			spatial,
		}
	}
}

pub(super) struct Candidate<'a> {
	reference: &'a Picture,
	pub cost: u32,
	pub mv: Mv,
	mvp: Mv,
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

impl Coder<'_> {
	fn predict_luma(&mut self, addr: usize, reference: &Picture, mv: Mv) {
		let (x, y) = self.origin(addr);
		let dst = &mut self.pic.planes[0];
		let start = at(dst, x, y);
		mc::predict(
			self.mc,
			&mut dst.data[start..],
			dst.stride,
			&reference.planes[0],
			x,
			y,
			16,
			16,
			mv[0],
			mv[1],
		);
	}

	fn predict_chroma(&mut self, addr: usize, reference: &Picture, mv: Mv) {
		let (x, y) = self.origin(addr);
		for c in 1..3 {
			let dst = &mut self.pic.planes[c];
			let start = at(dst, x / 2, y / 2);
			chroma_padded(
				&mut dst.data[start..],
				dst.stride,
				&reference.planes[c],
				x / 2,
				y / 2,
				8,
				8,
				mv,
			);
		}
	}

	/// Stop at the first row of luma blocks with a nonzero level. When all three planes quantize
	/// to zero the prediction already in the picture is the reconstruction.
	pub(super) fn probe_skip(&mut self, addr: usize, reference: &Picture, mv: Mv) -> bool {
		self.predict_luma(addr, reference, mv);
		let (x, y) = self.origin(addr);
		if (0..4).any(|row| self.quantize_luma(x, y, row, &self.luma).coded != 0) {
			return false;
		}
		self.predict_chroma(addr, reference, mv);
		let mut mb = Mb::new();
		self.quant_chroma(addr, &mut mb);
		mb.cbp == 0
	}

	/// Search in quarter-sample units. The predictors, rounded to whole samples, lead a small
	/// diamond by SAD straight from the reference. Then its best competes by SATD with the
	/// unrounded predictor, before half and quarter-sample refinement.
	pub(super) fn search<'a>(&mut self, addr: usize, reference: &'a Picture, predictors: Predictors) -> Candidate<'a> {
		let (x, y) = self.origin(addr);
		let Predictors {
			mvp,
			spatial: [a, b, c],
			..
		} = predictors;
		let temporal = reference.motion.mv[addr][0][0].map(i32::from);
		let range = [8192, self.max_vmv];
		let lambda = self.lambda;
		// The cost of `mv`'s bits, or `None` where the level or `mvd` can't code it.
		let bits = |mv: Mv| {
			let coded = (0..2)
				.all(|i| (-range[i]..range[i]).contains(&mv[i]) && (MVD_MIN..=MVD_MAX).contains(&(mv[i] - mvp[i])));
			// se(v) has the same length for either sign.
			coded.then(|| lambda * (ue_bits(2 * mv[0].abs_diff(mvp[0])) + ue_bits(2 * mv[1].abs_diff(mvp[1]))))
		};

		let plane = &reference.planes[0];
		let src = self.src.block(0, x, y);
		let kernels = self.kernels;
		// The whole-sample vectors whose block stays within the reference's padding, past which
		// every sample repeats the padding's.
		let padded = [(x, plane.width), (y, plane.height)].map(|(at, size)| {
			let (at, size, pad) = (at as i32, size as i32, PAD as i32);
			(4 * (-pad - at), 4 * (size + pad - 16 - at))
		});
		let sad = |mv: Mv| {
			if (0..2).any(|i| mv[i] < padded[i].0 || mv[i] > padded[i].1) {
				return None;
			}
			let bits = bits(mv)?;
			let start =
				at(plane, x, y) as isize + (mv[1] >> 2) as isize * plane.stride as isize + (mv[0] >> 2) as isize;
			let pred = Block {
				data: &plane.data[start as usize..],
				stride: plane.stride,
			};
			Some(kernels.sad16(src, pred) + bits)
		};
		let mut best = (u32::MAX, [0, 0]);
		let seeds = [mvp, a, b, c, temporal, [0, 0]]
			.map(|v| std::array::from_fn(|i| ((v[i] + 2) & !3).min(range[i] - 4).clamp(padded[i].0, padded[i].1)));
		for (i, &mv) in seeds.iter().enumerate() {
			if !seeds[..i].contains(&mv) {
				keep(&mut best, mv, sad(mv));
			}
		}
		descend(&mut best, 4, 16, sad);

		let whole = best.1;
		let mut satd = |mv: Mv| {
			let bits = bits(mv)?;
			self.predict_luma(addr, reference, mv);
			Some(self.satd16(x, y) + bits)
		};
		best = (u32::MAX, [0, 0]);
		keep(&mut best, whole, satd(whole));
		if mvp != whole {
			keep(&mut best, mvp, satd(mvp));
		}
		descend(&mut best, 2, 2, &mut satd);
		descend(&mut best, 1, 2, &mut satd);
		let (cost, mv) = best;
		Candidate {
			reference,
			cost,
			mv,
			mvp,
		}
	}

	/// Rebuild the winning prediction after trying intra modes, then code its residual.
	pub(super) fn inter(&mut self, addr: usize, candidate: &Candidate<'_>) -> Result<Mb, Error> {
		let Candidate { reference, mv, mvp, .. } = *candidate;
		self.predict_luma(addr, reference, mv);
		self.predict_chroma(addr, reference, mv);
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::Inter16x16;
		mb.mvd[0][0][0] = [mv[0] - mvp[0], mv[1] - mvp[1]];
		for row in 0..4 {
			let levels = self.quantize_luma(x0, y0, row, &self.luma);
			for b in 0..4 {
				self.luma4x4(&mut mb, 4 * row + b, &levels, b, x0 + 4 * b, y0 + 4 * row)?;
			}
		}
		self.chroma_residual(addr, &mut mb)?;
		Ok(mb)
	}
}
