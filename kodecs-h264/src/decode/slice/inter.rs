//! Inter prediction: motion vectors from their predictors and differences (8.4.1), direct
//! prediction (8.4.1.2), and the weighted samples of one or two references (8.4.2).

use super::{Around, Motion, Shape, Slice, Weighting, blk_index, part8};
use crate::decode::macroblock::{Kind, Mb, sub_partitions};
use crate::decode::mc::{self, PAD, Plane};
use crate::decode::refs::Ref;
use crate::syntax::{Error, Weight};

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

	/// Whether both lists' weights reduce 8-220 to the default average, 8-221.
	fn average(&self) -> bool {
		self.identity(0) && self.identity(1)
	}
}

/// `MinPositive` (8-140).
fn min_positive(x: i32, y: i32) -> i32 {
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

impl<'a> Slice<'a> {
	/// An inter macroblock: each partition's motion vectors and prediction, then the luma
	/// residual (8.4), leaving its motion in `motion`.
	pub(super) fn inter(&mut self, around: &Around, mb: &Mb, motion: &mut Motion) -> Result<(), Error> {
		let addr = around.addr;
		let mut spatial = None;
		let refs = |i: usize| [mb.ref_idx[0][i], mb.ref_idx[1][i]];
		let mvd = |i: usize, s: usize| [mb.mvd[0][i][s], mb.mvd[1][i][s]];
		match mb.kind {
			Kind::Direct => {
				for b8 in 0..4 {
					self.direct(around, motion, b8, &mut spatial)?;
				}
				self.predict_direct(addr, motion, [true; 4])?;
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
						self.direct(around, motion, i, &mut spatial)?;
						let mut blocks = [false; 4];
						blocks[i] = true;
						self.predict_direct(addr, motion, blocks)?;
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
		self.inter_residual(addr, mb)
	}

	/// One partition of `(x, y, w, h)` 4x4 blocks predicting from the lists in `pred` with
	/// reference indices `refs` and vector differences `mvd`: its motion vectors (8.4.1),
	/// recorded in `motion`, and its prediction.
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and syntax")]
	fn partition(
		&mut self,
		around: &Around,
		motion: &mut Motion,
		(x, y, w, h): (usize, usize, usize, usize),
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
			let mvp = self.mvp(around, motion, l, x, y, w, r.into(), shape);
			let v = self.check_mv([i32::from(mvp[0]) + mvd[l][0], i32::from(mvp[1]) + mvd[l][1]])?;
			ref_idx[l] = r;
			mv[l] = v;
			for by in y..y + h {
				for bx in x..x + w {
					motion.mv[l][bx + 4 * by] = v;
				}
			}
			for by in (y..y + h).step_by(2) {
				for bx in (x..x + w).step_by(2) {
					motion.ref_idx[l][part8(bx, by)] = r;
				}
			}
		}
		self.predict(around.addr, x, y, w, h, ref_idx, mv)
	}

	/// The list `l` motion of the 4x4 block at (`x`, `y`) relative to the current macroblock,
	/// which may lie in a neighbour (6.4.11.7): `None` when unavailable, a reference index of -1
	/// with a zero vector when intra or not predicting from the list. `start` is the current
	/// partition's first `luma4x4BlkIdx`, before which the current macroblock's blocks are
	/// decoded.
	pub(super) fn motion_at(
		&self,
		around: &Around,
		motion: &Motion,
		l: usize,
		x: isize,
		y: isize,
		start: usize,
	) -> Option<(i32, [i16; 2])> {
		let (n, bx, by) = match (x < 0, y < 0, x >= 4) {
			(true, true, _) => (around.d?, 3, 3),
			(true, false, _) => (around.a?, 3, y as usize),
			(false, true, false) => (around.b?, x as usize, 3),
			(false, true, true) => (around.c?, 0, 3),
			(false, false, true) => return None,
			(false, false, false) => {
				let (x, y) = (x as usize, y as usize);
				if blk_index(x, y) >= start {
					return None;
				}
				return Some((motion.ref_idx[l][part8(x, y)].into(), motion.mv[l][x + 4 * y]));
			}
		};
		let pic = &self.pic.motion;
		if pic.intra[n] {
			return Some((-1, [0, 0]));
		}
		Some((pic.ref_idx[n][l][part8(bx, by)].into(), pic.mv[n][l][bx + 4 * by]))
	}

	/// The list `l` motion vector predictor of the partition `w` 4x4 blocks wide at (`x`, `y`)
	/// with reference index `r` (8.4.1.3).
	#[expect(clippy::too_many_arguments, reason = "a partition's list, geometry, and reference")]
	pub(super) fn mvp(
		&self,
		around: &Around,
		motion: &Motion,
		l: usize,
		x: usize,
		y: usize,
		w: usize,
		r: i32,
		shape: Shape,
	) -> [i16; 2] {
		let start = blk_index(x, y);
		let (xi, yi) = (x as isize, y as isize);
		let a = self.motion_at(around, motion, l, xi - 1, yi, start);
		let b = self.motion_at(around, motion, l, xi, yi - 1, start);
		let c = self
			.motion_at(around, motion, l, xi + w as isize, yi - 1, start)
			.or_else(|| self.motion_at(around, motion, l, xi - 1, yi - 1, start));
		let unavailable = (-1, [0, 0]);
		let (ra, rb, rc) = (
			a.unwrap_or(unavailable),
			b.unwrap_or(unavailable),
			c.unwrap_or(unavailable),
		);
		let directional = match shape {
			Shape::Wide(0) => Some(rb),
			Shape::Wide(_) | Shape::Tall(0) => Some(ra),
			Shape::Tall(_) => Some(rc),
			Shape::Other => None,
		};
		if let Some((nr, mv)) = directional
			&& nr == r
		{
			return mv;
		}
		// With neither B nor C available, A stands in for both (8.4.1.3.1).
		let (rb, rc) = if b.is_none() && c.is_none() && a.is_some() {
			(ra, ra)
		} else {
			(rb, rc)
		};
		let matches = [ra, rb, rc].iter().filter(|n| n.0 == r).count();
		if matches == 1 {
			return [ra, rb, rc].into_iter().find(|n| n.0 == r).map_or([0, 0], |n| n.1);
		}
		let median = |i: usize| {
			let (p, q, s) = (ra.1[i], rb.1[i], rc.1[i]);
			p.max(q).min(p.min(q).max(s))
		};
		[median(0), median(1)]
	}

	/// Spatial direct prediction's reference indices and predictors, the same for every block
	/// of the macroblock (8.4.1.2.2).
	fn spatial(&self, around: &Around) -> Spatial {
		let empty = Motion::new();
		let mut ref_idx = [-1i8; 2];
		for (l, out) in ref_idx.iter_mut().enumerate() {
			let at = |x, y| self.motion_at(around, &empty, l, x, y, 0).map_or(-1, |n| n.0);
			let c = self
				.motion_at(around, &empty, l, 4, -1, 0)
				.or_else(|| self.motion_at(around, &empty, l, -1, -1, 0))
				.map_or(-1, |n| n.0);
			*out = min_positive(at(-1, 0), min_positive(at(0, -1), c)) as i8;
		}
		let mut mv = [[0; 2]; 2];
		if ref_idx == [-1, -1] {
			ref_idx = [0, 0];
		} else {
			for l in 0..2 {
				if ref_idx[l] >= 0 {
					mv[l] = self.mvp(around, &empty, l, 0, 0, 4, ref_idx[l].into(), Shape::Other);
				}
			}
		}
		Spatial { ref_idx, mv }
	}

	/// The motion of 8x8 block `b8` of a direct macroblock or sub-macroblock (8.4.1.2), into
	/// `motion`; `spatial` caches spatial direct prediction's per-macroblock part.
	pub(super) fn direct(
		&self,
		around: &Around,
		motion: &mut Motion,
		b8: usize,
		spatial: &mut Option<Spatial>,
	) -> Result<(), Error> {
		let col = self.refs[1].first().and_then(Option::as_ref).ok_or(Error::Reference)?;
		let cm = &col.pic.motion;
		let addr = around.addr;
		let intra = *cm.intra.get(addr).ok_or(Error::Reference)?;
		if self.direct_spatial && spatial.is_none() {
			*spatial = Some(self.spatial(around));
		}
		let (bx, by) = (2 * (b8 % 2), 2 * (b8 / 2));
		let corners = [bx + 4 * by, bx + 1 + 4 * by, bx + 4 * (by + 1), bx + 1 + 4 * (by + 1)];
		// Under direct_8x8_inference_flag the co-located block of all four is the one in the
		// macroblock's corner (8.4.1.2.1), so they share one motion.
		if self.direct_8x8 {
			let (ref_idx, mv) =
				self.direct_block(col, intra, addr, b8, 3 * (b8 % 2) + 12 * (b8 / 2), spatial.as_ref())?;
			for l in 0..2 {
				motion.ref_idx[l][b8] = ref_idx[l];
				for at in corners {
					motion.mv[l][at] = mv[l];
				}
			}
			return Ok(());
		}
		for at in corners {
			let (ref_idx, mv) = self.direct_block(col, intra, addr, b8, at, spatial.as_ref())?;
			for l in 0..2 {
				motion.ref_idx[l][b8] = ref_idx[l];
				motion.mv[l][at] = mv[l];
			}
		}
		Ok(())
	}

	/// The reference indices and motion vectors of a direct 4x4 block (8.4.1.2) whose co-located one
	/// is `at`, in 8x8 block `b8`, of macroblock `addr` of `col`, which is `intra` or not. A list left
	/// unused has a zero vector.
	#[inline(always)]
	fn direct_block(
		&self,
		col: &Ref,
		intra: bool,
		addr: usize,
		b8: usize,
		at: usize,
		spatial: Option<&Spatial>,
	) -> Result<([i8; 2], [[i16; 2]; 2]), Error> {
		let refs = self.refs;
		let cm = &col.pic.motion;
		let (mv_col, ref_col, pic_col) = if intra {
			([0, 0], -1, 0)
		} else {
			let l = if cm.ref_idx[addr][0][b8] >= 0 { 0 } else { 1 };
			(cm.mv[addr][l][at], cm.ref_idx[addr][l][b8], cm.refs[addr][l][b8])
		};
		if let Some(s) = spatial {
			let col_zero = !col.long_term && ref_col == 0 && mv_col.iter().all(|v| (-1..=1).contains(v));
			let mut mv = s.mv;
			for (mv, &r) in mv.iter_mut().zip(&s.ref_idx) {
				if r == 0 && col_zero {
					*mv = [0, 0];
				}
			}
			return Ok((s.ref_idx, mv));
		}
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
		Ok(([r0 as i8, 0], [self.check_mv(mv[0])?, self.check_mv(mv[1])?]))
	}

	/// Predicts the direct 8x8 blocks of `blocks` from their motion: whole, under
	/// `direct_8x8_inference_flag`, where every 4x4 block shares it, or block by block.
	pub(super) fn predict_direct(&mut self, addr: usize, motion: &Motion, blocks: [bool; 4]) -> Result<(), Error> {
		// One motion throughout, as spatial direct prediction mostly gives, predicts as one
		// block: interpolation works sample by sample, whatever the block's size.
		if blocks == [true; 4]
			&& motion.ref_idx.iter().all(|r| r.iter().all(|&i| i == r[0]))
			&& motion.mv.iter().all(|mv| mv.iter().all(|&v| v == mv[0]))
		{
			let ref_idx = [motion.ref_idx[0][0], motion.ref_idx[1][0]];
			return self.predict(addr, 0, 0, 4, 4, ref_idx, [motion.mv[0][0], motion.mv[1][0]]);
		}
		for b8 in (0..4).filter(|&b8| blocks[b8]) {
			let (bx, by) = (2 * (b8 % 2), 2 * (b8 / 2));
			let ref_idx = [motion.ref_idx[0][b8], motion.ref_idx[1][b8]];
			if self.direct_8x8 {
				let at = bx + 4 * by;
				self.predict(addr, bx, by, 2, 2, ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
			} else {
				for (x, y) in [(bx, by), (bx + 1, by), (bx, by + 1), (bx + 1, by + 1)] {
					let at = x + 4 * y;
					self.predict(addr, x, y, 1, 1, ref_idx, [motion.mv[0][at], motion.mv[1][at]])?;
				}
			}
		}
		Ok(())
	}

	/// The reference list `l`'s entry `r`, which must hold a picture.
	fn reference(&self, l: usize, r: i8) -> Result<&'a Ref, Error> {
		let list: &'a [Option<Ref>] = self.refs[l];
		list.get(r as usize).and_then(Option::as_ref).ok_or(Error::Reference)
	}

	/// The weights of a block predicting from list entries `ref_idx` (8.4.2.3) for luma, Cb,
	/// and Cr, or `None` for the default: an average, or a copy.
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
				let (luma, chroma) = (1 << table.luma_log2_denom, 1 << table.chroma_log2_denom);
				let inferred = Weight {
					luma_weight: luma,
					luma_offset: 0,
					chroma_weight: [chroma; 2],
					chroma_offset: [0; 2],
				};
				let finest = e0.is_some() && e1.is_some() && luma.max(chroma) == 128;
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

	/// Predicts the partition of `w` by `h` 4x4 blocks at (`x`, `y`) of macroblock `addr` from
	/// list entries `ref_idx` (-1 where a list is unused) with motion vectors `mv`, luma and
	/// chroma (8.4.2).
	#[expect(clippy::too_many_arguments, reason = "a partition's geometry and motion")]
	pub(super) fn predict(
		&mut self,
		addr: usize,
		x: usize,
		y: usize,
		w: usize,
		h: usize,
		ref_idx: [i8; 2],
		mv: [[i16; 2]; 2],
	) -> Result<(), Error> {
		let mv = mv.map(|mv| mv.map(i32::from));
		let refs = [
			(ref_idx[0] >= 0).then(|| self.reference(0, ref_idx[0])).transpose()?,
			(ref_idx[1] >= 0).then(|| self.reference(1, ref_idx[1])).transpose()?,
		];
		let weights = self.weights(ref_idx, refs)?;
		let (x0, y0) = self.origin(addr);
		let (lx, ly) = (x0 + 4 * x, y0 + 4 * y);
		let (pw, ph) = (4 * w, 4 * h);
		let (cx, cy, half) = (lx / 2, ly / 2, [pw / 2, ph / 2]);
		// Predicts from list `l` alone into `dst`, Y, Cb, and Cr with rows `strides` apart.
		let kernels = self.kernels;
		let from = |l: usize, r: &Ref, [y, cb, cr]: [&mut [u8]; 3], strides: [usize; 2]| {
			let ([src, src_cb, src_cr], mv) = (&r.pic.planes, mv[l]);
			mc::predict(kernels, y, strides[0], src, lx, ly, pw, ph, mv[0], mv[1]);
			chroma_planes(kernels, [cb, cr], strides[1], [src_cb, src_cr], [cx, cy], half, mv);
		};
		// The first prediction goes straight into the picture, and what follows works on it there.
		let [y, cb, cr] = &mut self.pic.planes;
		let strides = [y.stride, cb.stride];
		let (at, at_chroma) = ((ly + PAD) * strides[0] + lx + PAD, (cy + PAD) * strides[1] + cx + PAD);
		let mut dst = [&mut y.data[at..], &mut cb.data[at_chroma..], &mut cr.data[at_chroma..]];
		let blocks = [(strides[0], [pw, ph]), (strides[1], half), (strides[1], half)];
		match refs {
			[Some(r), None] | [None, Some(r)] => {
				let l = usize::from(refs[0].is_none());
				from(l, r, dst.each_mut().map(|dst| &mut **dst), strides);
				let Some(weights) = weights else { return Ok(()) };
				for ((dst, wt), (stride, [w, h])) in dst.into_iter().zip(weights).zip(blocks) {
					if !wt.identity(l) {
						by_width!(weight1, w, dst, stride, h, wt, l);
					}
				}
			}
			[Some(r0), Some(r1)] => {
				from(0, r0, dst.each_mut().map(|dst| &mut **dst), strides);
				let mut other = ([0; 256], [[0; 128]; 2]);
				let (y, [cb, cr]) = &mut other;
				from(1, r1, [y, cb, cr], [16; 2]);
				let other = [&other.0[..], &other.1[0], &other.1[1]];
				for (c, ((dst, other), (stride, [w, h]))) in dst.into_iter().zip(other).zip(blocks).enumerate() {
					match weights.map(|w| w[c]).filter(|wt| !wt.average()) {
						None => by_width!(average, w, dst, stride, other, h),
						Some(wt) => by_width!(weight2, w, dst, stride, other, h, wt),
					}
				}
			}
			[None, None] => return Err(Error::Reference),
		}
		Ok(())
	}
}

/// Where in `src`'s samples the footprint of a `w` by `h` chroma block at (`x`, `y`) displaced by the
/// luma vector `mv` starts, and the eighths of a sample past it, unless it leaves the padding, which
/// replicates the edges as [`chroma`]'s clipping does.
#[inline(always)]
fn footprint(src: &Plane, [x, y]: [usize; 2], [w, h]: [usize; 2], mv: [i32; 2]) -> Option<(usize, [u8; 2])> {
	let (ix, iy) = (x as i64 + i64::from(mv[0] >> 3), y as i64 + i64::from(mv[1] >> 3));
	let pad = PAD as i64;
	// The footprint is one sample wider and taller than the block.
	let inside = ix >= -pad
		&& iy >= -pad
		&& ix + (w as i64) < src.width as i64 + pad
		&& iy + (h as i64) < src.height as i64 + pad;
	inside.then(|| {
		let at = (iy + pad) as usize * src.stride + (ix + pad) as usize;
		(at, mv.map(|v| (v & 7) as u8))
	})
}

/// [`chroma`] from a reference picture's padded plane: straight from its samples where the block's
/// footprint stays inside the padding, and through [`chroma`] elsewhere.
#[cfg(any(test, feature = "encode"))]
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
	match footprint(src, [x, y], [w, h], mv) {
		Some((at, fraction)) => {
			mc::kernels::portable::chroma(dst, stride, &src.data, at, src.stride, [w, h], fraction);
		}
		None => chroma(dst, stride, src, x, y, w, h, mv),
	}
}

/// [`chroma_padded`] for Cb and Cr at once, by `kernels`.
fn chroma_planes(
	kernels: &mc::Kernels,
	[cb_dst, cr_dst]: [&mut [u8]; 2],
	stride: usize,
	[cb, cr]: [&Plane; 2],
	[x, y]: [usize; 2],
	[w, h]: [usize; 2],
	mv: [i32; 2],
) {
	// A picture's chroma planes have one layout.
	match footprint(cb, [x, y], [w, h], mv) {
		Some((at, fraction)) => {
			let (dst, src) = ([cb_dst, cr_dst], [&cb.data[..], &cr.data[..]]);
			kernels.chroma(dst, stride, src, at, cb.stride, [w, h], fraction);
		}
		None => {
			chroma(cb_dst, stride, cb, x, y, w, h, mv);
			chroma(cr_dst, stride, cr, x, y, w, h, mv);
		}
	}
}

/// 4:2:0 chroma sample interpolation (8.4.2.2.2): the `w` by `h` block at (`x`, `y`) from
/// `src`, displaced by the luma vector `mv`, in eighth chroma samples, into `dst` with rows
/// `stride` apart.
#[expect(clippy::too_many_arguments, reason = "a block's geometry and motion")]
pub(crate) fn chroma(dst: &mut [u8], stride: usize, src: &Plane, x: usize, y: usize, w: usize, h: usize, mv: [i32; 2]) {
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
			dst[by * stride + bx] = ((v + 32) >> 6) as u8;
		}
	}
}

/// Replaces `h` rows of `W` samples from `data[0]`, `stride` apart, by `f` of each and of the one
/// at its place in `other`, rows 16 apart.
#[inline(always)]
fn combine<const W: usize>(data: &mut [u8], stride: usize, other: &[u8], h: usize, f: impl Fn(u8, u8) -> u8) {
	for y in 0..h {
		let row: &mut [u8; W] = (&mut data[y * stride..y * stride + W]).try_into().expect("W samples");
		let other: &[u8; W] = other[16 * y..16 * y + W].try_into().expect("W samples");
		// Every sample is read before any is written, which is what lets the compiler vectorize.
		let mut out = [0; W];
		for x in 0..W {
			out[x] = f(row[x], other[x]);
		}
		*row = out;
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

/// Two lists' weighted samples (8-220), list 0's in place over `h` rows of `W` from `data[0]`,
/// `stride` apart, and list 1's in `other`, rows 16 apart.
fn weight2<const W: usize>(data: &mut [u8], stride: usize, other: &[u8], h: usize, wt: Weights) {
	// The weights, and their sum, are within -128..=128, which keeps the sum of products within 16
	// bits. Its rounding might not fit, so it follows the shift, all but the last bit of it.
	let [w0, w1] = wt.w.map(|w| w as i16);
	let offset = ((wt.o[0] + wt.o[1] + 1) >> 1) as i16;
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	if W <= 8 {
		// SAFETY: the target has the feature, by the `cfg`.
		unsafe { mc::simd::weighted::<W>(data, stride, other, h, [w0, w1], wt.log_wd, offset) };
		return;
	}
	combine::<W>(data, stride, other, h, |p, q| {
		let sum = (i16::from(p) * w0 + i16::from(q) * w1) >> wt.log_wd;
		(((sum + 1) >> 1) + offset).clamp(0, 255) as u8
	});
}

/// Two lists' default average (8-221), as [`weight2`] takes them.
fn average<const W: usize>(data: &mut [u8], stride: usize, other: &[u8], h: usize) {
	combine::<W>(data, stride, other, h, |p, q| {
		((u16::from(p) + u16::from(q) + 1) >> 1) as u8
	});
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::decode::mc::Set;
	use crate::rng::Rng;

	/// Every kernel set's chroma, read straight from padded planes, matches [`chroma`]'s clipping, for
	/// every block size and vectors inside, across, and past the padding.
	#[test]
	fn padded_chroma_matches_clipped() {
		let sets = [Set::Scalar, Set::Portable, Set::Baseline, Set::Intrinsics, Set::Asm];
		let kernels: Vec<_> = sets.into_iter().filter_map(mc::Kernels::new).collect();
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
				chroma(want, 8, plane, x, y, w, h, mv);
				let mut got = [0u8; 64];
				chroma_padded(&mut got, 8, plane, x, y, w, h, mv);
				assert_eq!(got, *want, "{w}x{h} at ({x}, {y}), mv {mv:?}");
			}
			for kernels in &kernels {
				let mut got = [[0u8; 64]; 2];
				let dst = got.each_mut().map(|got| &mut got[..]);
				chroma_planes(kernels, dst, 8, planes.each_ref(), [x, y], [w, h], mv);
				assert_eq!(got, want, "{kernels:?}, {w}x{h} at ({x}, {y}), mv {mv:?}");
			}
		}
	}

	/// Weighted samples match 8-218 to 8-221 worked in 32 bits, for every weight a slice may carry: the
	/// extremes against each other at every sample, and the rest at random.
	#[test]
	fn weighted_samples_match_the_equations() {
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
				let mut got = samples[0];
				weight2::<16>(&mut got, 16, &samples[1], 1, wt);
				assert_eq!(got, want, "{wt:?}, {samples:?}");
				let mut got = samples[0];
				weight2::<8>(&mut got, 16, &samples[1], 1, wt);
				assert_eq!(got[..8], want[..8], "{wt:?}, {samples:?}");
				assert_eq!(got[8..], samples[0][8..], "8 samples");
			}
			let mut got = samples[0];
			average::<16>(&mut got, 16, &samples[1], 1);
			assert_eq!(
				got,
				std::array::from_fn(|i| ((p[i] + q[i] + 1) >> 1) as u8),
				"{samples:?}"
			);
		}
	}
}
