//! Inter prediction: motion vectors from their predictors and differences (8.4.1), direct
//! prediction (8.4.1.2), and the weighted samples of one or two references (8.4.2).

use super::{Around, Motion, Ref, Shape, Slice, Weighting, blk_index, fill, part8, same};
use crate::decode::macroblock::{Kind, Mb, sub_partitions};
use crate::decode::mc::{self, Block, PAD, Plane, Write};
use crate::decode::picture::{self, Picture};
use crate::syntax::{Error, Weight, WeightTable};
use std::ops::Range;

/// Runs `$f::<w>`, so each row is a fixed-length loop the compiler vectorizes.
macro_rules! by_width {
	($f:ident, $w:expr, $($arg:expr),*) => {
		match $w {
			16 => $f::<16>($($arg),*),
			8 => $f::<8>($($arg),*),
			4 => $f::<4>($($arg),*),
			2 => $f::<2>($($arg),*),
			w => unreachable!("no {w}-wide block"),
		}
	};
}

/// Spatial direct prediction's per-macroblock outcome (8.4.1.2.2): each list's reference index,
/// -1 where unused, and predicted motion vector, zero where unused or under
/// `directZeroPredictionFlag`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Spatial {
	ref_idx: [i8; 2],
	mv: [[i16; 2]; 2],
}

/// A neighbouring block's reference index and motion vector, unless it is unavailable.
type Near = Option<(i8, [i16; 2])>;

/// The macroblock of the first list 1 picture, `col`, at the address of the current one.
struct Colocated<'a> {
	col: &'a Ref,
	intra: bool,
	mv: &'a [[[i16; 2]; 16]; 2],
	ref_idx: &'a [[i8; 4]; 2],
	refs: &'a [[u64; 4]; 2],
}

/// The list `l` motion of the 4x4 block at (`x`, `y`) of macroblock `n`, if there is one. An intra
/// macroblock is stored as predicting from neither list.
fn stored(pic: &picture::Motion, l: usize, n: Option<usize>, x: usize, y: usize) -> Near {
	n.map(|n| (pic.ref_idx[n][l][part8(x, y)], pic.mv[n][l][x + 4 * y]))
}

/// The 4x4 blocks of 8x8 block `b8`, in raster order.
fn corners(b8: usize) -> [usize; 4] {
	let first = 2 * (b8 % 2) + 8 * (b8 / 2 % 2);
	[first, first + 1, first + 4, first + 5]
}

/// The one of [`corners`] in the macroblock's own corner, whose co-located block all four use under
/// `direct_8x8_inference_flag` (8.4.1.2.1).
fn outer(b8: usize) -> usize {
	3 * (b8 % 2) + 12 * (b8 / 2 % 2)
}

/// The motion vector predictor of a partition with reference index `r` from its neighbours A, B, and C
/// (8.4.1.3).
#[inline(always)]
pub(super) fn predictor([a, b, c]: [Near; 3], r: i8, shape: Shape) -> [i16; 2] {
	let directional = match shape {
		Shape::Wide(0) => b,
		Shape::Wide(_) | Shape::Tall(0) => a,
		Shape::Tall(_) => c,
		Shape::Other => None,
	};
	if let Some((nr, mv)) = directional
		&& nr == r
	{
		return mv;
	}
	// With neither B nor C available, A stands in for both (8.4.1.3.1).
	if b.is_none() && c.is_none() {
		return a.map_or([0, 0], |a| a.1);
	}
	let unavailable = (-1, [0, 0]);
	let (ra, a) = a.unwrap_or(unavailable);
	let (rb, b) = b.unwrap_or(unavailable);
	let (rc, c) = c.unwrap_or(unavailable);
	match (ra == r, rb == r, rc == r) {
		(true, false, false) => a,
		(false, true, false) => b,
		(false, false, true) => c,
		_ => {
			let median = |i: usize| a[i].max(b[i]).min(a[i].min(b[i]).max(c[i]));
			[median(0), median(1)]
		}
	}
}

/// One component's weights (8.4.2.3): `logWD`, and `w` and `o` by list.
#[derive(Debug, Clone, Copy)]
struct Weights {
	log_wd: u32,
	w: [i32; 2],
	o: [i32; 2],
}

impl Weights {
	/// Whether list `l` alone weights each sample to itself: 8-218 and 8-219 with `w` of
	/// `2^logWD` and no offset, as a reference without explicit weights gets.
	fn identity(&self, l: usize) -> bool {
		self.w[l] == 1 << self.log_wd && self.o[l] == 0
	}

	/// Both lists' weights, as the kernels take them. A slice's are within -128..=128, and its offsets
	/// within -128..=127.
	fn both(&self) -> mc::Weights {
		mc::Weights {
			log_wd: self.log_wd as u8,
			w0: self.w[0] as i16,
			w1: self.w[1] as i16,
			o0: self.o[0] as i16,
			o1: self.o[1] as i16,
		}
	}
}

/// `MinPositive` (8-140).
fn min_positive(x: i8, y: i8) -> i8 {
	if x >= 0 && y >= 0 { x.min(y) } else { x.max(y) }
}

/// `DistScaleFactor` (8-150, 8-151) of the current picture at `cur` between references at
/// `poc0` and `poc1`, which differ.
fn dist_scale(cur: i32, poc0: i32, poc1: i32) -> i32 {
	let tb = (i64::from(cur) - i64::from(poc0)).clamp(-128, 127) as i32;
	let td = (i64::from(poc1) - i64::from(poc0)).clamp(-128, 127) as i32;
	let tx = (16384 + (td / 2).abs()) / td;
	((tb * tx + 32) >> 6).clamp(-1024, 1023)
}

/// The weights a reference without explicit ones gets (7.4.3.2).
fn inferred(table: &WeightTable) -> Weight {
	Weight {
		luma_weight: 1 << table.luma_log2_denom,
		luma_offset: 0,
		chroma_weight: [1 << table.chroma_log2_denom; 2],
		chroma_offset: [0; 2],
	}
}

impl<'a> Slice<'a> {
	/// An inter macroblock: each partition's motion vectors and prediction, then the luma
	/// residual (8.4), leaving its motion in `motion`.
	pub(super) fn inter(&mut self, around: &Around, mb: &Mb, coded: u32, motion: &mut Motion) -> Result<(), Error> {
		let mut spatial = None;
		let refs = |i: usize| [mb.ref_idx[0][i], mb.ref_idx[1][i]];
		let mvd = |i: usize, s: usize| [mb.mvd[0][i][s], mb.mvd[1][i][s]];
		match mb.kind {
			Kind::Direct => {
				self.direct(around, motion, 0..4, &mut spatial)?;
				self.predict_direct(around, motion, [true; 4])?;
			}
			Kind::Inter16x16 => {
				self.partition(
					around,
					motion,
					(0, 0, 4, 4),
					mb.pred[0],
					refs(0),
					mvd(0, 0),
					Shape::Other,
				)?;
			}
			Kind::Inter16x8 => {
				for i in 0..2 {
					let geometry = (0, 2 * i, 4, 2);
					self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, 0), Shape::Wide(i))?;
				}
			}
			Kind::Inter8x16 => {
				for i in 0..2 {
					let geometry = (2 * i, 0, 2, 4);
					self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, 0), Shape::Tall(i))?;
				}
			}
			_ => {
				for i in 0..4 {
					if mb.pred[i] == 0 {
						self.direct(around, motion, i..i + 1, &mut spatial)?;
						let mut blocks = [false; 4];
						blocks[i] = true;
						self.predict_direct(around, motion, blocks)?;
						continue;
					}
					let (bx, by) = (2 * (i % 2), 2 * (i / 2));
					for s in 0..sub_partitions(mb.sub[i]) {
						let (sx, sy, w, h) = match mb.sub[i] {
							0 => (0, 0, 2, 2),
							1 => (0, s, 2, 1),
							2 => (s, 0, 1, 2),
							_ => (s % 2, s / 2, 1, 1),
						};
						let geometry = (bx + sx, by + sy, w, h);
						self.partition(around, motion, geometry, mb.pred[i], refs(i), mvd(i, s), Shape::Other)?;
					}
				}
			}
		}
		self.inter_residual(around, mb, coded)
	}

	/// One partition of `(x, y, w, h)` 4x4 blocks predicting from the lists in `pred` with
	/// reference indices `refs` and vector differences `mvd`: its motion vectors (8.4.1),
	/// recorded in `motion`, and its prediction.
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and syntax")]
	fn partition(
		&mut self,
		around: &Around,
		motion: &mut Motion,
		geometry @ (x, y, w, h): (usize, usize, usize, usize),
		pred: u8,
		refs: [u8; 2],
		mvd: [[i32; 2]; 2],
		shape: Shape,
	) -> Result<(), Error> {
		let mut ref_idx = [-1i8; 2];
		let mut mv = [[0i16; 2]; 2];
		for l in 0..2 {
			if pred & (1 << l) == 0 {
				continue;
			}
			let r = refs[l] as i8;
			ref_idx[l] = r;
			mv[l] = self.vector(around, motion, l, (x, y, w), r, mvd[l], shape)?;
			fill(&mut motion.mv[l], geometry, mv[l]);
			let indices = &mut motion.ref_idx[l];
			let b8 = part8(x, y);
			match (w, h) {
				(4, 4) => *indices = [r; 4],
				(4, _) => indices.as_chunks_mut::<2>().0[b8 / 2 % 2] = [r; 2],
				(_, 4) => {
					indices[b8 % 4] = r;
					indices[(b8 + 2) % 4] = r;
				}
				_ => indices[b8 % 4] = r,
			}
		}
		self.predict(around, geometry, ref_idx, mv)
	}

	/// The list `l` motion vector of the partition `w` 4x4 blocks wide at (`x`, `y`), with reference index
	/// `r` and vector difference `mvd` (8.4.1).
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and syntax")]
	#[inline(never)]
	fn vector(
		&self,
		around: &Around,
		motion: &Motion,
		l: usize,
		(x, y, w): (usize, usize, usize),
		r: i8,
		mvd: [i32; 2],
		shape: Shape,
	) -> Result<[i16; 2], Error> {
		let mvp = predictor(self.near(around, motion, l, x, y, w), r, shape);
		self.check_mv([i32::from(mvp[0]) + mvd[0], i32::from(mvp[1]) + mvd[1]])
	}

	/// The list `l` motion of the partition `w` 4x4 blocks wide at (`x`, `y`)'s neighbours A, B, and C, or
	/// D where C is unavailable (6.4.11.7, 8.4.1.3.2): `None` when unavailable, a reference index of -1
	/// with a zero vector when intra or not predicting from the list. `motion` holds the current
	/// macroblock's earlier partitions.
	#[inline(always)]
	pub(super) fn near(&self, around: &Around, motion: &Motion, l: usize, x: usize, y: usize, w: usize) -> [Near; 3] {
		let pic = &self.pic.motion;
		let within = |x: usize, y: usize| Some((motion.ref_idx[l][part8(x, y)], motion.mv[l][x + 4 * y]));
		let a = match x {
			0 => stored(pic, l, around.a, 3, y),
			_ => within(x - 1, y),
		};
		let b = match y {
			0 => stored(pic, l, around.b, x, 3),
			_ => within(x, y - 1),
		};
		let c = match (x + w < 4, y) {
			(true, 0) => stored(pic, l, around.b, x + w, 3),
			(false, 0) => stored(pic, l, around.c, 0, 3),
			// A later partition is not decoded yet.
			(true, _) if blk_index(x + w, y - 1) < blk_index(x, y) => within(x + w, y - 1),
			_ => None,
		};
		if c.is_some() {
			return [a, b, c];
		}
		let d = match (x, y) {
			(0, 0) => stored(pic, l, around.d, 3, 3),
			(0, _) => stored(pic, l, around.a, 3, y - 1),
			(_, 0) => stored(pic, l, around.b, x - 1, 3),
			_ => within(x - 1, y - 1),
		};
		[a, b, d]
	}

	/// Spatial direct prediction's reference indices and predictors, the same for every block
	/// of the macroblock (8.4.1.2.2).
	fn spatial(&self, around: &Around, motion: &Motion) -> Spatial {
		let mut near = [[None; 3]; 2];
		let mut ref_idx = [-1; 2];
		for l in 0..2 {
			near[l] = self.near(around, motion, l, 0, 0, 4);
			for (r, _) in near[l].into_iter().flatten() {
				ref_idx[l] = min_positive(ref_idx[l], r);
			}
		}
		let mut mv = [[0; 2]; 2];
		if ref_idx == [-1, -1] {
			ref_idx = [0, 0];
		} else {
			for l in 0..2 {
				if ref_idx[l] >= 0 {
					mv[l] = predictor(near[l], ref_idx[l], Shape::Other);
				}
			}
		}
		Spatial { ref_idx, mv }
	}

	/// The motion of the 8x8 blocks `blocks` of a direct macroblock or sub-macroblock (8.4.1.2), into
	/// `motion`; `spatial` caches spatial direct prediction's per-macroblock part.
	pub(super) fn direct(
		&self,
		around: &Around,
		motion: &mut Motion,
		blocks: Range<usize>,
		spatial: &mut Option<Spatial>,
	) -> Result<(), Error> {
		let col = self.refs[1].first().and_then(Option::as_ref).ok_or(Error::Reference)?;
		let cm = &col.pic.motion;
		let addr = around.addr;
		let colocated = Colocated {
			col,
			intra: *cm.intra.get(addr).ok_or(Error::Reference)?,
			mv: &cm.mv[addr],
			ref_idx: &cm.ref_idx[addr],
			refs: &cm.refs[addr],
		};
		if self.direct_spatial {
			let spatial = *spatial.get_or_insert_with(|| self.spatial(around, motion));
			self.direct_spatial(&colocated, motion, blocks, spatial);
			return Ok(());
		}
		for b8 in blocks {
			// Under direct_8x8_inference_flag all four blocks share one motion.
			if self.direct_8x8 {
				let mv = self.direct_temporal(&colocated, motion, b8, outer(b8))?;
				for at in corners(b8) {
					[motion.mv[0][at], motion.mv[1][at]] = mv;
				}
				continue;
			}
			for at in corners(b8) {
				let mv = self.direct_temporal(&colocated, motion, b8, at)?;
				[motion.mv[0][at], motion.mv[1][at]] = mv;
			}
		}
		Ok(())
	}

	/// [`direct`](Self::direct) from `spatial`, which every block shares unless the co-located one is
	/// still (8.4.1.2.2).
	#[inline(always)]
	fn direct_spatial(&self, colocated: &Colocated, motion: &mut Motion, blocks: Range<usize>, spatial: Spatial) {
		let Spatial { ref_idx, mv } = spatial;
		for l in 0..2 {
			if blocks == (0..4) {
				motion.ref_idx[l] = [ref_idx[l]; 4];
				motion.mv[l] = [mv[l]; 16];
				continue;
			}
			for b8 in blocks.clone() {
				motion.ref_idx[l][b8] = ref_idx[l];
				for at in corners(b8) {
					motion.mv[l][at] = mv[l];
				}
			}
		}
		// A still block (colZeroFlag) stops only a vector of reference index 0 that moves, so most
		// macroblocks need no look at theirs.
		let stops = [0, 1].map(|l| ref_idx[l] == 0 && mv[l] != [0, 0]);
		if stops == [false; 2] || colocated.intra || colocated.col.long_term {
			return;
		}
		for b8 in blocks {
			let l = usize::from(colocated.ref_idx[0][b8] < 0);
			if colocated.ref_idx[l][b8] != 0 {
				continue;
			}
			for at in corners(b8) {
				let from = if self.direct_8x8 { outer(b8) } else { at };
				if colocated.mv[l][from].iter().all(|v| (-1..=1).contains(v)) {
					for (mv, _) in motion.mv.iter_mut().zip(stops).filter(|(_, stops)| *stops) {
						mv[at] = [0, 0];
					}
				}
			}
		}
	}

	/// The motion vectors of a direct 4x4 block whose co-located one is `at`, in 8x8 block `b8`, and
	/// `b8`'s reference indices into `motion` (8.4.1.2.3).
	#[inline(always)]
	fn direct_temporal(
		&self,
		colocated: &Colocated,
		motion: &mut Motion,
		b8: usize,
		at: usize,
	) -> Result<[[i16; 2]; 2], Error> {
		let refs = self.refs;
		let col = colocated.col;
		let (mv_col, ref_col, pic_col) = if colocated.intra {
			([0, 0], -1, 0)
		} else {
			let l = usize::from(colocated.ref_idx[0][b8] < 0);
			(colocated.mv[l][at], colocated.ref_idx[l][b8], colocated.refs[l][b8])
		};
		// The lowest index of list 0 naming the picture the co-located block predicted from
		// (8.4.1.2.3).
		let r0 = if ref_col < 0 {
			0
		} else {
			refs[0]
				.iter()
				.position(|r| r.as_ref().is_some_and(|r| r.id == pic_col))
				.ok_or(Error::Reference)?
		};
		let pic0 = refs[0].get(r0).and_then(Option::as_ref).ok_or(Error::Reference)?;
		let mv_col = mv_col.map(i32::from);
		let mv = if pic0.long_term || col.poc == pic0.poc {
			[mv_col, [0, 0]]
		} else {
			let scale = dist_scale(self.poc, pic0.poc, col.poc);
			let mv0 = mv_col.map(|v| (scale * v + 128) >> 8);
			[mv0, [mv0[0] - mv_col[0], mv0[1] - mv_col[1]]]
		};
		motion.ref_idx[0][b8] = r0 as i8;
		motion.ref_idx[1][b8] = 0;
		Ok([self.check_mv(mv[0])?, self.check_mv(mv[1])?])
	}

	/// Predicts the direct 8x8 blocks of `blocks` from their motion: whole, under
	/// `direct_8x8_inference_flag`, where every 4x4 block shares it, or block by block.
	pub(super) fn predict_direct(&mut self, around: &Around, motion: &Motion, blocks: [bool; 4]) -> Result<(), Error> {
		// One motion throughout, as spatial direct prediction mostly gives, predicts as one
		// block: interpolation works sample by sample, whatever the block's size.
		if blocks == [true; 4] && motion.ref_idx.iter().all(same) && motion.mv.iter().all(same) {
			let ref_idx = [motion.ref_idx[0][0], motion.ref_idx[1][0]];
			return self.predict(around, (0, 0, 4, 4), ref_idx, [motion.mv[0][0], motion.mv[1][0]]);
		}
		for b8 in (0..4).filter(|&b8| blocks[b8]) {
			let (bx, by) = (2 * (b8 % 2), 2 * (b8 / 2));
			let ref_idx = [motion.ref_idx[0][b8], motion.ref_idx[1][b8]];
			if self.direct_8x8 {
				let at = bx + 4 * by;
				self.predict(around, (bx, by, 2, 2), ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
			} else {
				for (x, y) in [(bx, by), (bx + 1, by), (bx, by + 1), (bx + 1, by + 1)] {
					let at = x + 4 * y;
					self.predict(around, (x, y, 1, 1), ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
				}
			}
		}
		Ok(())
	}

	/// Predicts by default when every explicit weight is the inferred one, as encoders often send.
	pub(super) fn settle_weighting(&mut self) {
		if let Weighting::Explicit(table) = self.weighting {
			let inferred = inferred(table);
			// At the finest denominator two inferred weights sum past what a block may use.
			let finest = table.luma_log2_denom.max(table.chroma_log2_denom) == 7;
			if !finest && table.l0.iter().chain(&table.l1).all(|w| *w == inferred) {
				self.weighting = Weighting::Default;
			}
		}
	}

	/// The weights of a block predicting from list entries `ref_idx` (8.4.2.3) for luma, Cb,
	/// and Cr, or `None` for the default: an average, or a copy.
	#[inline(never)]
	fn weights(&self, ref_idx: [i8; 2], refs: [Option<&Ref>; 2]) -> Result<Option<[Weights; 3]>, Error> {
		match self.weighting {
			Weighting::Default => Ok(None),
			Weighting::Implicit => {
				let [Some(pic0), Some(pic1)] = refs else {
					return Ok(None);
				};
				let (mut w0, mut w1) = (32, 32);
				if pic0.poc != pic1.poc && !pic0.long_term && !pic1.long_term {
					let scale = dist_scale(self.poc, pic0.poc, pic1.poc) >> 2;
					if (-64..=128).contains(&scale) {
						(w0, w1) = (64 - scale, scale);
					}
				}
				if w0 == w1 {
					return Ok(None);
				}
				let w = Weights {
					log_wd: 5,
					w: [w0, w1],
					o: [0, 0],
				};
				Ok(Some([w; 3]))
			}
			Weighting::Explicit(table) => {
				let entry = |l: usize| {
					let list = if l == 0 { &table.l0 } else { &table.l1 };
					match ref_idx[l] {
						r if r < 0 => Ok(None),
						r => list.get(r as usize).map(Some).ok_or(Error::Range),
					}
				};
				let (e0, e1) = (entry(0)?, entry(1)?);
				// Most references carry the inferred weights, which predict as the default does. At the
				// finest denominator two of them sum past the limit below.
				let inferred = inferred(table);
				let finest = table.luma_log2_denom.max(table.chroma_log2_denom) == 7;
				let finest = finest && e0.is_some() && e1.is_some();
				if !finest && [e0, e1].into_iter().flatten().all(|e| *e == inferred) {
					return Ok(None);
				}
				let luma = Weights {
					log_wd: table.luma_log2_denom.into(),
					w: [e0.map_or(0, |e| e.luma_weight), e1.map_or(0, |e| e.luma_weight)],
					o: [e0.map_or(0, |e| e.luma_offset), e1.map_or(0, |e| e.luma_offset)],
				};
				let chroma = |c: usize| Weights {
					log_wd: table.chroma_log2_denom.into(),
					w: [
						e0.map_or(0, |e| e.chroma_weight[c]),
						e1.map_or(0, |e| e.chroma_weight[c]),
					],
					o: [
						e0.map_or(0, |e| e.chroma_offset[c]),
						e1.map_or(0, |e| e.chroma_offset[c]),
					],
				};
				let weights = [luma, chroma(0), chroma(1)];
				// Bi-predictive weights sum within -128..=128, or 127 at the finest denominator
				// (8-298).
				if e0.is_some() && e1.is_some() {
					for w in &weights {
						let sum = w.w[0] + w.w[1];
						if sum < -128 || sum > if w.log_wd == 7 { 127 } else { 128 } {
							return Err(Error::Range);
						}
					}
				}
				Ok(Some(weights))
			}
		}
	}

	/// Predicts the partition of `(x, y, w, h)` 4x4 blocks of the current macroblock from list entries
	/// `ref_idx` (-1 where a list is unused) with motion vectors `mv`, luma and chroma (8.4.2).
	pub(super) fn predict(
		&mut self,
		around: &Around,
		(x, y, w, h): (usize, usize, usize, usize),
		ref_idx: [i8; 2],
		mv: [[i16; 2]; 2],
	) -> Result<(), Error> {
		// An unused list's index is past any list's end.
		let refs = [0, 1].map(|l| self.refs[l].get(ref_idx[l] as usize).and_then(Option::as_ref));
		if (0..2).any(|l| refs[l].is_none() && ref_idx[l] >= 0) {
			return Err(Error::Reference);
		}
		let mv = mv.map(|mv| mv.map(i32::from));
		let (x0, y0) = around.origin;
		let block = Block {
			x: x0 + 4 * x,
			y: y0 + 4 * y,
			w: 4 * w,
			h: 4 * h,
		};
		if !matches!(self.weighting, Weighting::Default)
			&& let Some(weights) = self.weights(ref_idx, refs)?
		{
			return self.predict_weighted(block, refs, mv, &weights);
		}
		let (mut dst, strides) = samples(self.pic, block);
		match refs {
			[Some(r), None] => compensate(self.kernels, Write::Put, &mut dst, strides, &r.pic, block, mv[0]),
			[None, Some(r)] => compensate(self.kernels, Write::Put, &mut dst, strides, &r.pic, block, mv[1]),
			[Some(r0), Some(r1)] => {
				compensate(self.kernels, Write::Put, &mut dst, strides, &r0.pic, block, mv[0]);
				compensate(self.kernels, Write::Average, &mut dst, strides, &r1.pic, block, mv[1]);
			}
			[None, None] => return Err(Error::Reference),
		}
		Ok(())
	}

	/// Predicts `block` from `refs`, displaced by `mv`, by `weights` for luma, Cb, and Cr (8.4.2.3.2).
	#[inline(never)]
	fn predict_weighted(
		&mut self,
		block: Block,
		refs: [Option<&Ref>; 2],
		mv: [[i32; 2]; 2],
		weights: &[Weights; 3],
	) -> Result<(), Error> {
		let l = usize::from(refs[0].is_none());
		let first = refs[l].ok_or(Error::Reference)?;
		// The first prediction goes straight into the picture, and what follows works on it there.
		let (mut dst, strides) = samples(self.pic, block);
		compensate(self.kernels, Write::Put, &mut dst, strides, &first.pic, block, mv[l]);
		let half = (strides[1], [block.w / 2, block.h / 2]);
		let sizes = [(strides[0], [block.w, block.h]), half, half];
		let Some(second) = refs[1].filter(|_| l == 0) else {
			for ((dst, &wt), (stride, [w, h])) in dst.into_iter().zip(weights).zip(sizes) {
				if !wt.identity(l) {
					by_width!(weight1, w, dst, stride, h, wt, l);
				}
			}
			return Ok(());
		};
		let mut other = ([0; 256], [[0; 128]; 2]);
		let (y, [cb, cr]) = &mut other;
		compensate(
			self.kernels,
			Write::Put,
			&mut [y, cb, cr],
			[16; 2],
			&second.pic,
			block,
			mv[1],
		);
		let other = [&other.0[..], &other.1[0], &other.1[1]];
		for (((dst, other), &wt), (stride, [w, h])) in dst.into_iter().zip(other).zip(weights).zip(sizes) {
			self.kernels.blend(dst, stride, other, [w, h], wt.both());
		}
		Ok(())
	}
}

/// `pic`'s samples from `block`'s corner on, in Y, Cb, and Cr, and the strides of luma's rows and
/// chroma's.
#[inline(always)]
fn samples(pic: &mut Picture, block: Block) -> ([&mut [u8]; 3], [usize; 2]) {
	let [y, cb, cr] = &mut pic.planes;
	let strides = [y.stride, cb.stride];
	let at = (block.y + PAD) * strides[0] + block.x + PAD;
	let at_chroma = (block.y / 2 + PAD) * strides[1] + block.x / 2 + PAD;
	let dst = [&mut y.data[at..], &mut cb.data[at_chroma..], &mut cr.data[at_chroma..]];
	(dst, strides)
}

/// Predicts `block`, displaced by the luma vector `mv`, from `pic` into `dst`: Y, Cb, and Cr, with rows
/// `strides` apart.
// Inlined, which keeps the slices out of memory: see `by_register` in `mc/interpolate.rs`.
#[inline(always)]
fn compensate(
	kernels: &mc::Kernels,
	write: Write,
	[y, cb, cr]: &mut [&mut [u8]; 3],
	strides: [usize; 2],
	pic: &Picture,
	block: Block,
	mv: [i32; 2],
) {
	let [src, src_cb, src_cr] = &pic.planes;
	let luma_inside = mc::interpolate(kernels, write, y, strides[0], src, block, mv);
	let (at, size) = ([block.x / 2, block.y / 2], [block.w / 2, block.h / 2]);
	if luma_inside {
		// Chroma has the same padding in half the picture, so its footprint is inside too.
		debug_assert!(inside(src_cb, at, size, mv));
		let at = place(src_cb, at, mv);
		let src = [&src_cb.data[..], &src_cr.data[..]];
		kernels.chroma(write, [cb, cr], strides[1], src, at, src_cb.stride, size, eighths(mv));
	} else {
		chroma_planes(kernels, write, [cb, cr], strides[1], [src_cb, src_cr], at, size, mv);
	}
}

/// Where in `src`'s samples the chroma block at (`x`, `y`) starts, displaced by the whole samples of the
/// luma vector `mv`, with its footprint inside the padding.
#[inline(always)]
fn place(src: &Plane, [x, y]: [usize; 2], mv: [i32; 2]) -> usize {
	let from = |at: usize, v: i32| (at + PAD).wrapping_add_signed((v >> 3) as isize);
	from(y, mv[1]) * src.stride + from(x, mv[0])
}

/// The eighths of a chroma sample past [`place`]'s.
fn eighths(mv: [i32; 2]) -> [u8; 2] {
	mv.map(|v| (v & 7) as u8)
}

/// Whether the footprint of a `w` by `h` chroma block at (`x`, `y`) displaced by the luma vector `mv`
/// stays inside `src`'s padding, which replicates the edges as [`chroma`]'s clipping does.
fn inside(src: &Plane, [x, y]: [usize; 2], [w, h]: [usize; 2], mv: [i32; 2]) -> bool {
	let (ix, iy) = (x as i64 + i64::from(mv[0] >> 3), y as i64 + i64::from(mv[1] >> 3));
	let pad = PAD as i64;
	// The footprint is one sample wider and taller than the block.
	ix >= -pad && iy >= -pad && ix + (w as i64) < src.width as i64 + pad && iy + (h as i64) < src.height as i64 + pad
}

/// [`chroma`] from a reference picture's padded plane: straight from its samples where the block's
/// footprint stays inside the padding, and through [`chroma`] elsewhere.
#[cfg(test)]
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub(crate) fn chroma_padded(
	dst: &mut [u8],
	stride: usize,
	src: &Plane,
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	mv: [i32; 2],
) {
	if inside(src, [x, y], [w, h], mv) {
		let at = place(src, [x, y], mv);
		let block = crate::api::Block {
			dst_stride: stride,
			src_stride: src.stride,
			at,
			width: w,
			height: h,
		};
		let [fx, fy] = eighths(mv);
		assert!(
			crate::api::chroma(dst, &src.data, block, fx, fy, Write::Put),
			"invalid chroma block"
		);
	} else {
		chroma(Write::Put, dst, stride, src, x, y, w, h, mv);
	}
}

/// [`chroma_padded`] for Cb and Cr at once, by `kernels`.
#[inline(always)]
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
fn chroma_planes(
	kernels: &mc::Kernels,
	write: Write,
	[cb_dst, cr_dst]: [&mut [u8]; 2],
	stride: usize,
	[cb, cr]: [&Plane; 2],
	[x, y]: [usize; 2],
	[w, h]: [usize; 2],
	mv: [i32; 2],
) {
	// A picture's chroma planes have one layout.
	if inside(cb, [x, y], [w, h], mv) {
		let (dst, src) = ([cb_dst, cr_dst], [&cb.data[..], &cr.data[..]]);
		kernels.chroma(
			write,
			dst,
			stride,
			src,
			place(cb, [x, y], mv),
			cb.stride,
			[w, h],
			eighths(mv),
		);
	} else {
		chroma(write, cb_dst, stride, cb, x, y, w, h, mv);
		chroma(write, cr_dst, stride, cr, x, y, w, h, mv);
	}
}

/// 4:2:0 chroma sample interpolation (8.4.2.2.2): the `w` by `h` block at (`x`, `y`) from
/// `src`, displaced by the luma vector `mv`, in eighth chroma samples, into `dst` with rows
/// `stride` apart.
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
fn chroma(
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

/// List `l`'s explicitly weighted samples (8-218, 8-219), in place over `h` rows of `W` from
/// `data[0]`, `stride` apart.
fn weight1<const W: usize>(data: &mut [u8], stride: usize, h: usize, wt: Weights, l: usize) {
	// With logWD 0 the rounding term is 0 and the shift nothing, so one expression serves both. A
	// weight is within -128..=128, and 128 only with logWD 7, so 16 bits hold every step.
	let round = ((1 << wt.log_wd) >> 1) as i16;
	let (scale, offset) = (wt.w[l] as i16, wt.o[l] as i16);
	for y in 0..h {
		let row: &mut [u8; W] = (&mut data[y * stride..y * stride + W]).try_into().expect("W samples");
		for p in row {
			*p = (((i16::from(*p) * scale + round) >> wt.log_wd) + offset).clamp(0, 255) as u8;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::decode::mc::Kernels;
	use crate::rng::Rng;

	/// Every kernel set's chroma, read straight from padded planes, matches [`chroma`]'s clipping, for
	/// every block size and vectors inside, across, and past the padding.
	#[test]
	fn padded_chroma_matches_clipped() {
		mc::each_vectors(padded_chroma);
	}

	fn padded_chroma(vectors: mc::Vectors) {
		let kernels = [Kernels::Scalar, Kernels::Simd];
		let mut rng = Rng::new(4);
		for _ in 0..5_000 {
			let (width, height) = (8 + rng.below(24) as usize, 8 + rng.below(24) as usize);
			let planes = [0; 2].map(|_| {
				let mut plane = Plane::new(width, height);
				for y in 0..height {
					for x in 0..width {
						plane.data[(y + PAD) * plane.stride + x + PAD] = rng.next() as u8;
					}
				}
				plane.extend();
				plane
			});
			let w = [2, 4, 8][rng.below(3) as usize];
			let h = [2, 4, 8][rng.below(3) as usize];
			let x = rng.below((width - w + 1) as u64) as usize;
			let y = rng.below((height - h + 1) as u64) as usize;
			let reach = 8 * (PAD as i32 + 40);
			let mv = [0; 2].map(|_| rng.below(2 * reach as u64) as i32 - reach);
			let mut want = [[0u8; 64]; 2];
			for (want, plane) in want.iter_mut().zip(&planes) {
				chroma(Write::Put, want, 8, plane, x, y, w, h, mv);
				let mut got = [0u8; 64];
				chroma_padded(&mut got, 8, plane, x, y, w, h, mv);
				assert_eq!(got, *want, "{vectors:?}, {w}x{h} at ({x}, {y}), mv {mv:?}");
			}
			// Averaged with what was there, `before`.
			let before = [[(); 64]; 2].map(|v| v.map(|()| rng.next() as u8));
			let mut average = before;
			for (average, plane) in average.iter_mut().zip(&planes) {
				chroma(Write::Average, average, 8, plane, x, y, w, h, mv);
			}
			for i in 0..64 {
				let predicted = i % 8 < w && i / 8 < h;
				for c in 0..2 {
					let (p, q) = (u16::from(before[c][i]), u16::from(want[c][i]));
					let mean = if predicted { (p + q).div_ceil(2) } else { p };
					assert_eq!(u16::from(average[c][i]), mean);
				}
			}
			for kernels in &kernels {
				for (write, before, want) in [(Write::Put, [[0; 64]; 2], want), (Write::Average, before, average)] {
					let mut got = before;
					let dst = got.each_mut().map(|got| &mut got[..]);
					chroma_planes(kernels, write, dst, 8, planes.each_ref(), [x, y], [w, h], mv);
					assert_eq!(
						got, want,
						"{vectors:?}, {kernels:?}, {write:?}, {w}x{h} at ({x}, {y}), mv {mv:?}"
					);
				}
			}
		}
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
			let wt = Weights { log_wd, w, o };
			let samples = [0; 2].map(|_| [0; 16].map(|_: u8| pick(0, 255) as u8));
			let [p, q] = samples.map(|v| v.map(i32::from));
			for l in 0..2 {
				let mut got = samples[l];
				weight1::<16>(&mut got, 16, 1, wt, l);
				let want = [p, q][l].map(|v| {
					let scaled = if log_wd >= 1 {
						(v * w[l] + (1 << (log_wd - 1))) >> log_wd
					} else {
						v * w[l]
					};
					(scaled + o[l]).clamp(0, 255) as u8
				});
				assert_eq!(got, want, "{wt:?}, list {l}, {samples:?}");
			}
			let limit = if log_wd == 7 { 127 } else { 128 };
			if (-128..=limit).contains(&(w[0] + w[1])) {
				let want: [u8; 16] = std::array::from_fn(|i| {
					let sum = p[i] * w[0] + q[i] * w[1] + (1 << log_wd);
					((sum >> (log_wd + 1)) + ((o[0] + o[1] + 1) >> 1)).clamp(0, 255) as u8
				});
				for kernels in [Kernels::Scalar, Kernels::Simd] {
					for width in [16, 8, 4, 2] {
						let mut got = samples[0];
						kernels.blend(&mut got, 16, &samples[1], [width, 1], wt.both());
						assert_eq!(
							got[..width],
							want[..width],
							"{vectors:?}, {kernels:?}, {wt:?}, {samples:?}"
						);
						assert_eq!(
							got[width..],
							samples[0][width..],
							"{vectors:?}, {kernels:?}, {width} samples"
						);
					}
				}
			}
		}
	}

	/// Every width and height of weighted block reads and writes its own rows alone, at any stride,
	/// and blocks or weights that the kernel refuses leave the first prediction as it was.
	#[test]
	fn weighted_blocks_keep_to_their_rows() {
		mc::each_vectors(|vectors| {
			let mut rng = Rng::new(11);
			let wt = Weights {
				log_wd: 5,
				w: [-20, 84],
				o: [3, -90],
			};
			for (width, height) in [16, 8, 4, 2].into_iter().flat_map(|w| (1..=16).map(move |h| (w, h))) {
				let stride = width + rng.below(9) as usize;
				let first: Vec<u8> = (0..(height - 1) * stride + width).map(|_| rng.next() as u8).collect();
				let second: Vec<u8> = (0..(height - 1) * 16 + width).map(|_| rng.next() as u8).collect();
				let [mut want, mut got] = [(); 2].map(|()| first.clone());
				Kernels::Scalar.blend(&mut want, stride, &second, [width, height], wt.both());
				Kernels::Simd.blend(&mut got, stride, &second, [width, height], wt.both());
				assert_eq!(got, want, "{vectors:?}, {width}x{height}, {stride} apart");

				let block = crate::api::Block {
					dst_stride: stride,
					src_stride: 16,
					at: 0,
					width,
					height,
				};
				let end = second.len() - 1;
				assert!(!crate::api::blend(&mut got, &second[..end], block, wt.both()));
				let end = got.len() - 1;
				assert!(!crate::api::blend(&mut got[..end], &second, block, wt.both()));
				for (w0, w1, o0, log_wd) in [
					(-129, 0, 0, 5),
					(0, 129, 0, 5),
					(65, 64, 0, 5),
					(1, 1, 128, 5),
					(1, 1, 0, 8),
				] {
					let weights = mc::Weights {
						log_wd,
						w0,
						w1,
						o0,
						o1: 0,
					};
					assert!(!crate::api::blend(&mut got, &second, block, weights));
				}
				assert_eq!(got, want, "a refused block");
			}
		});
	}
}
