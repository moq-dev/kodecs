//! P macroblock analysis: `P_Skip` probed first, then a motion search for one 16x16 partition
//! in each reference picture, then the cheapest of the best vector, Intra 16x16, and, where
//! intra looks likely, Intra 4x4 by SATD, with no rate-distortion optimization.
//!
//! Live content mostly holds still or pans, so the search starts from the vectors the motion
//! vector predictor, `P_Skip`, neighbours A to D, and the last picture's macroblocks here, right,
//! and below hold, refines the cheapest by SAD with x264's hexagon then a square at full
//! samples, checks the predictor by SATD, and refines by SATD with a diamond at half and quarter
//! samples, read from half-sample planes each reference computes once. Skip probes and inter
//! residuals take x264's inter deadzone and decimation, zeroing blocks whose few small levels
//! cost more bits than they restore.

use crate::decode::macroblock::{Kind, Mb, raster};
use crate::decode::mc::{self, Filter, Kernels, PAD, Plane};
use crate::decode::picture::{Format, Motion, Picture};
use crate::decode::slice::inter::chroma;
use crate::decode::tables::chroma_qp;
use crate::decode::transform::{self, FLAT_4X4};
use crate::syntax::Error;

use super::macroblock::{Around, Coder, add, at, residual, ue_bits};
use super::transform::{decimate_score, quant_chroma_dc, quant4x4, sad16x16, satd16x16};

/// How far past the picture's edges a searched block may reach, in luma samples, as x264 allows.
const MARGIN: i32 = 24;

/// How far past the picture's edges the half-sample planes reach: [`MARGIN`], the sample the
/// refinement adds, and the rest of the kernels' 4-sample step.
const HALF_MARGIN: usize = 28;

/// The most hexagon steps one search takes, each up to 2 samples, as x264's default range of 16
/// allows.
const STEPS: usize = 8;

/// A reference picture, with the half samples the motion search reads.
pub struct Reference {
	/// The decoded picture, its edges padded.
	pub pic: Picture,
	/// The luma half samples b, h, and j (8.4.2.2.1) at each integer position, as the decoder's
	/// `H`, `V`, and `Hv` kernels compute them, [`HALF_MARGIN`] past the picture's edges.
	half: [Plane; 3],
	/// The id the deblocking filter compares pictures by, never 0.
	pub id: u64,
}

impl Reference {
	/// Buffers for a picture of `format`.
	pub fn new(format: &Format) -> Self {
		let pic = Picture::new(format, 0);
		let luma = &pic.planes[0];
		let half = std::array::from_fn(|_| Plane::new(luma.width, luma.height));
		Self { pic, half, id: 0 }
	}

	/// Readies the reconstructed picture in [`pic`](Self::pic) for prediction as `id`: pads its
	/// edges and computes its half samples.
	pub fn update(&mut self, id: u64, kernels: &Kernels) {
		self.id = id;
		self.pic.extend();
		let luma = &self.pic.planes[0];
		let stride = luma.stride;
		let (cols, rows) = (luma.width + 2 * HALF_MARGIN, luma.height + 2 * HALF_MARGIN);
		for (half, kind) in self.half.iter_mut().zip([Filter::H, Filter::V, Filter::Hv]) {
			for ty in (0..rows).step_by(16) {
				let h = (rows - ty).min(16);
				let mut tx = 0;
				while tx < cols {
					// The width is a multiple of 16 and the margins of 4.
					let w = [16, 8, 4].into_iter().find(|&w| w <= cols - tx).unwrap_or(4);
					let (x, y) = (PAD - HALF_MARGIN + tx, PAD - HALF_MARGIN + ty);
					let origin = (y - 2) * stride + x - 2;
					mc::filter(
						kernels,
						kind,
						&mut half.data[y * stride + x..],
						stride,
						&luma.data,
						origin,
						stride,
						w,
						h,
					);
					tx += w;
				}
			}
		}
	}

	/// The 16x16 luma prediction of the block at (`x`, `y`) displaced by `mv`, in quarter
	/// samples, into `out`: the decoder's interpolation, from the half-sample planes, for a block
	/// within [`MARGIN`] of the picture.
	fn predict(&self, x: i32, y: i32, mv: [i32; 2], out: &mut [u8; 256]) {
		let (bx, by) = (x + (mv[0] >> 2), y + (mv[1] >> 2));
		let rows = |(kind, dx, dy): (Filter, usize, usize)| {
			let plane = match kind {
				Filter::Copy => &self.pic.planes[0],
				Filter::H => &self.half[0],
				Filter::V => &self.half[1],
				Filter::Hv => &self.half[2],
			};
			let (px, py) = (bx + (PAD + dx) as i32, by + (PAD + dy) as i32);
			(&plane.data[py as usize * plane.stride + px as usize..], plane.stride)
		};
		match mc::plan((mv[0] & 3) as u8, (mv[1] & 3) as u8) {
			(first, None) => {
				let (a, stride) = rows(first);
				for (row, out) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
					out.copy_from_slice(&a[row * stride..][..16]);
				}
			}
			(first, Some(second)) => {
				let ((a, sa), (b, sb)) = (rows(first), rows(second));
				for (row, out) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
					let (a, b) = (&a[row * sa..][..16], &b[row * sb..][..16]);
					for ((o, &a), &b) in out.iter_mut().zip(a).zip(b) {
						*o = ((u16::from(a) + u16::from(b) + 1) >> 1) as u8;
					}
				}
			}
		}
	}
}

/// `se(v)`'s length for `value`.
fn se_bits(value: i32) -> u32 {
	let mapped = if value > 0 {
		2 * value.unsigned_abs() - 1
	} else {
		2 * value.unsigned_abs()
	};
	ue_bits(mapped)
}

/// `ref_idx_l0`'s length for `r` among `refs` references: `te(v)` (9.1.2), absent with one.
fn ref_bits(r: usize, refs: usize) -> u32 {
	match refs {
		0 | 1 => 0,
		2 => 1,
		_ => ue_bits(r as u32),
	}
}

/// The list 0 motion of 4x4 block `blk` (raster) of macroblock `n` (8.4.1.3.2): its reference
/// index and vector, or -1 and a zero vector for an intra macroblock.
fn neighbour(motion: &Motion, n: usize, blk: usize) -> (i8, [i32; 2]) {
	if motion.intra[n] {
		return (-1, [0, 0]);
	}
	let mv = motion.mv[n][0][blk];
	(
		motion.ref_idx[n][0][blk % 4 / 2 + 2 * (blk / 8)],
		[mv[0].into(), mv[1].into()],
	)
}

/// The motion of neighbours A, B, and C of a 16x16 partition, C replaced by D where
/// unavailable, `None` where unavailable (8.4.1.3.2).
fn neighbours(motion: &Motion, around: &Around) -> [Option<(i8, [i32; 2])>; 3] {
	let c = around.c.map(|n| neighbour(motion, n, 12));
	[
		around.a.map(|n| neighbour(motion, n, 3)),
		around.b.map(|n| neighbour(motion, n, 12)),
		c.or_else(|| around.d.map(|n| neighbour(motion, n, 15))),
	]
}

/// The motion vector predictor of a 16x16 partition with reference index `r` (8.4.1.3).
fn mvp(motion: &Motion, around: &Around, r: i8) -> [i32; 2] {
	let [a, b, c] = neighbours(motion, around);
	// With neither B nor C available, A stands in for both (8.4.1.3.1).
	let (b, c) = if b.is_none() && c.is_none() { (a, a) } else { (b, c) };
	let n = [a, b, c].map(|n| n.unwrap_or((-1, [0, 0])));
	if n.iter().filter(|n| n.0 == r).count() == 1 {
		return n.iter().find(|n| n.0 == r).map_or([0, 0], |n| n.1);
	}
	let median = |i: usize| {
		let (p, q, s) = (n[0].1[i], n[1].1[i], n[2].1[i]);
		p.max(q).min(p.min(q).max(s))
	};
	[median(0), median(1)]
}

/// `P_Skip`'s vector (8.4.1.1): zero beside a picture edge or a still neighbour A or B
/// predicting from the nearest reference, otherwise the predictor.
fn skip_mv(motion: &Motion, around: &Around) -> [i32; 2] {
	let still = (0, [0, 0]);
	match (
		around.a.map(|n| neighbour(motion, n, 3)),
		around.b.map(|n| neighbour(motion, n, 12)),
	) {
		(Some(a), Some(b)) if a != still && b != still => mvp(motion, around, 0),
		_ => [0, 0],
	}
}

/// The motion of an inter macroblock's one 16x16 partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Partition {
	/// `ref_idx_l0`.
	pub r: u8,
	/// The vector, in quarter samples.
	pub mv: [i32; 2],
}

/// One reference's motion search for the 16x16 block at (`x`, `y`).
struct Search<'a> {
	/// The source block's first row.
	src: &'a [u8],
	/// The source's row stride.
	stride: usize,
	reference: &'a Reference,
	x: i32,
	y: i32,
	/// The vector predictor, against which a vector's bits count.
	mvp: [i32; 2],
	lambda: u32,
	/// The quarter-sample vectors the search may choose, least and greatest by component: within
	/// [`MARGIN`] of the picture and the level's range.
	lo: [i32; 2],
	hi: [i32; 2],
}

impl Search<'_> {
	/// The weighted bits of coding `mv` against the predictor.
	fn bits(&self, mv: [i32; 2]) -> u32 {
		self.lambda * (se_bits(mv[0] - self.mvp[0]) + se_bits(mv[1] - self.mvp[1]))
	}

	/// The cost of full-sample vector `mv`: its SAD and bits.
	fn sad(&self, mv: [i32; 2]) -> u32 {
		let plane = &self.reference.pic.planes[0];
		let (px, py) = (self.x + mv[0] + PAD as i32, self.y + mv[1] + PAD as i32);
		let pred = &plane.data[py as usize * plane.stride + px as usize..];
		sad16x16(self.src, self.stride, pred, plane.stride) + self.bits([4 * mv[0], 4 * mv[1]])
	}

	/// The cost of quarter-sample vector `mv`: its SATD and bits.
	fn satd(&self, mv: [i32; 2]) -> u32 {
		let mut pred = [0u8; 256];
		self.reference.predict(self.x, self.y, mv, &mut pred);
		satd16x16(self.src, self.stride, &pred, 16) + self.bits(mv)
	}

	/// Whether the search may choose quarter-sample vector `mv`.
	fn inside(&self, mv: [i32; 2]) -> bool {
		(0..2).all(|i| (self.lo[i]..=self.hi[i]).contains(&mv[i]))
	}

	/// The cheapest vector found from quarter-sample `candidates`, and its SATD cost.
	fn run(&self, candidates: &[[i32; 2]]) -> (u32, [i32; 2]) {
		let (min, max) = (self.lo.map(|v| (v + 3).div_euclid(4)), self.hi.map(|v| v.div_euclid(4)));
		let mut tried = [[0; 2]; 10];
		let mut count = 0;
		let mut best = (u32::MAX, [0, 0]);
		for &c in candidates {
			let mv = [
				((c[0] + 2) >> 2).clamp(min[0], max[0]),
				((c[1] + 2) >> 2).clamp(min[1], max[1]),
			];
			if tried[..count].contains(&mv) {
				continue;
			}
			tried[count] = mv;
			count += 1;
			best = best.min((self.sad(mv), mv));
		}
		let step = |best: &mut (u32, [i32; 2]), offsets: &[[i32; 2]]| {
			let center = best.1;
			for [dx, dy] in offsets {
				let mv = [center[0] + dx, center[1] + dy];
				if (min[0]..=max[0]).contains(&mv[0]) && (min[1]..=max[1]).contains(&mv[1]) {
					*best = (*best).min((self.sad(mv), mv));
				}
			}
			best.1 != center
		};
		for _ in 0..STEPS {
			if !step(&mut best, &[[-2, 0], [-1, -2], [1, -2], [2, 0], [1, 2], [-1, 2]]) {
				break;
			}
		}
		step(
			&mut best,
			&[[-1, -1], [0, -1], [1, -1], [-1, 0], [1, 0], [-1, 1], [0, 1], [1, 1]],
		);
		let mv = best.1.map(|v| 4 * v);
		let mut best = (self.satd(mv), mv);
		// The predictor's own fraction, which a pan's vectors share, as x264 tries.
		if self.mvp != mv && self.inside(self.mvp) {
			best = best.min((self.satd(self.mvp), self.mvp));
		}
		// Half samples, then quarter samples, each at most twice.
		for step in [2, 1] {
			for _ in 0..2 {
				let center = best.1;
				for [dx, dy] in [[0, -1], [-1, 0], [1, 0], [0, 1]] {
					let mv = [center[0] + step * dx, center[1] + step * dy];
					if self.inside(mv) {
						best = best.min((self.satd(mv), mv));
					}
				}
				if best.1 == center {
					break;
				}
			}
		}
		best
	}
}

impl Coder<'_> {
	/// Chooses and codes macroblock `addr` of a P picture, returning its syntax, `P_Skip`
	/// included, and for an inter one, its reference index and vector. Fails with `Range` where
	/// a coefficient leaves the range the decoder scales, which `I_PCM` codes instead.
	pub fn code_p(&mut self, addr: usize) -> Result<(Mb, Option<Partition>), Error> {
		let around = self.around(addr);
		let skip = skip_mv(&self.pic.motion, &around);
		if self.probe_skip(addr, skip) {
			return Ok((Mb::new(), Some(Partition { r: 0, mv: skip })));
		}

		let (x0, y0) = self.origin(addr);
		let (x, y) = (x0 as i32, y0 as i32);
		let luma = &self.pic.planes[0];
		let (width, height) = (luma.width as i32, luma.height as i32);
		let [(hmin, hmax), (vmin, vmax)] = self.mv_range;
		let lo = [(-4 * (MARGIN + x)).max(hmin), (-4 * (MARGIN + y)).max(vmin)];
		let hi = [
			(4 * (width + MARGIN - 16 - x)).min(hmax),
			(4 * (height + MARGIN - 16 - y)).min(vmax),
		];
		// Where to start: the vectors of neighbours A to D, and of the last picture's macroblocks
		// here, right, and below, as x264 takes them; an I picture's are all intra.
		let motion = &self.pic.motion;
		let last = &self.refs[0].pic.motion;
		let width = self.mbs.width;
		let spatial = [(around.a, 3), (around.b, 12), (around.c, 12), (around.d, 15)]
			.map(|(n, blk)| n.map(|n| neighbour(motion, n, blk)).filter(|n| n.0 >= 0).map(|n| n.1));
		let temporal = [
			Some(addr),
			(addr % width + 1 < width).then_some(addr + 1),
			(addr + width < last.intra.len()).then_some(addr + width),
		]
		.map(|n| {
			n.filter(|&n| !last.intra[n]).map(|n| {
				let mv = last.mv[n][0][0];
				[i32::from(mv[0]), i32::from(mv[1])]
			})
		});
		let src = &self.src.planes[0][y0 * self.src.strides[0] + x0..];
		let mut best = (u32::MAX, 0, [0; 2], [0; 2]);
		for (r, reference) in self.refs.iter().enumerate() {
			let mvp = mvp(motion, &around, r as i8);
			let mut candidates = [[0; 2]; 10];
			let mut count = 0;
			for c in [Some(mvp), Some(skip), Some([0, 0])]
				.into_iter()
				.chain(spatial)
				.chain(temporal)
				.flatten()
			{
				candidates[count] = c;
				count += 1;
			}
			let search = Search {
				src,
				stride: self.src.strides[0],
				reference,
				x,
				y,
				mvp,
				lambda: self.lambda,
				lo,
				hi,
			};
			let (cost, mv) = search.run(&candidates[..count]);
			let cost = cost + self.lambda * ref_bits(r, self.refs.len());
			if cost < best.0 {
				best = (cost, r as u8, mv, mvp);
			}
		}

		// Intra where it costs less. I_NxN is tried, as long as it does cost less, only where
		// intra is likely: beside an intra neighbour or co-located macroblock, or where Intra
		// 16x16 already beats the vector (x264's fast intra decision).
		let best16 = self.best16(addr);
		let likely = best16.0 < best.0
			|| self.refs[0].pic.motion.intra[addr]
			|| [around.a, around.b, around.c, around.d]
				.into_iter()
				.flatten()
				.any(|n| self.pic.motion.intra[n]);
		let attempt = if likely {
			self.intra4x4(addr, &around, best.0.min(best16.0))?
		} else {
			None
		};
		let intra = match attempt {
			Some(mb) => Some(mb),
			None if best16.0 < best.0 => Some(self.intra16x16(addr, best16.1)?),
			None => None,
		};
		if let Some(mut mb) = intra {
			self.chroma(addr, &mut mb)?;
			return Ok((mb, None));
		}
		let (_, r, mv, mvp) = best;
		let mb = self.inter(addr, r, mv, mvp)?;
		if mb.cbp == 0 && r == 0 && mv == skip {
			// The same picture as P_Skip, in fewer bits.
			return Ok((Mb::new(), Some(Partition { r: 0, mv: skip })));
		}
		Ok((mb, Some(Partition { r, mv })))
	}

	/// Predicts macroblock `addr` from reference `r` displaced by `mv` into the picture, luma
	/// and chroma, with the decoder's interpolation.
	fn predict(&mut self, addr: usize, r: u8, mv: [i32; 2]) {
		self.predict_luma(addr, r, mv);
		self.predict_chroma(addr, r, mv);
	}

	/// [`predict`](Self::predict)'s luma.
	fn predict_luma(&mut self, addr: usize, r: u8, mv: [i32; 2]) {
		let (x0, y0) = self.origin(addr);
		let reference = &self.refs[usize::from(r)];
		let plane = &mut self.pic.planes[0];
		let start = at(plane, x0, y0);
		let stride = plane.stride;
		mc::predict(
			self.kernels,
			&mut plane.data[start..],
			stride,
			&reference.pic.planes[0],
			x0,
			y0,
			16,
			16,
			mv[0],
			mv[1],
		);
	}

	/// [`predict`](Self::predict)'s chroma.
	fn predict_chroma(&mut self, addr: usize, r: u8, mv: [i32; 2]) {
		let (x0, y0) = self.origin(addr);
		let reference = &self.refs[usize::from(r)];
		for c in 1..3 {
			let plane = &mut self.pic.planes[c];
			let start = at(plane, x0 / 2, y0 / 2);
			let stride = plane.stride;
			chroma(
				&mut plane.data[start..],
				stride,
				&reference.pic.planes[c],
				x0 / 2,
				y0 / 2,
				8,
				8,
				mv,
			);
		}
	}

	/// Whether macroblock `addr` predicted with `P_Skip`'s vector `mv` leaves a residual inter
	/// coding would drop whole: every level 0 after x264's decimation. Leaves the prediction in
	/// the picture, which is then the reconstruction.
	fn probe_skip(&mut self, addr: usize, mv: [i32; 2]) -> bool {
		self.predict_luma(addr, 0, mv);
		let (x0, y0) = self.origin(addr);
		let mut levels = [0; 16];
		let mut score = 0;
		for at in 0..16 {
			let w = residual(self.src, &self.pic.planes[0], 0, x0 + 4 * (at % 4), y0 + 4 * (at / 4));
			if quant4x4(&w, self.qp, 0, false, &mut levels) > 0 {
				score += decimate_score(&levels);
				if score >= 6 {
					return false;
				}
			}
		}
		self.predict_chroma(addr, 0, mv);
		let qpc = chroma_qp(self.qp);
		for c in 1..3 {
			let mut dc = [0; 4];
			let mut score = 0;
			for (blk, dc) in dc.iter_mut().enumerate() {
				let w = residual(
					self.src,
					&self.pic.planes[c],
					c,
					x0 / 2 + 4 * (blk % 2),
					y0 / 2 + 4 * (blk / 2),
				);
				*dc = w[0];
				if quant4x4(&w, qpc, 1, false, &mut levels) > 0 {
					score += decimate_score(&levels[..15]);
					if score >= 7 {
						return false;
					}
				}
			}
			if quant_chroma_dc(&dc, qpc, false, &mut [0; 4]) > 0 {
				return false;
			}
		}
		true
	}

	/// Codes macroblock `addr` as `P_L0_16x16` from reference `r` with vector `mv` against
	/// predictor `mvp`, and reconstructs it. As x264 does, it drops an 8x8 luma block's levels
	/// when they score under 4 to [`decimate_score`], and the whole luma residual under 6.
	fn inter(&mut self, addr: usize, r: u8, mv: [i32; 2], mvp: [i32; 2]) -> Result<Mb, Error> {
		self.predict(addr, r, mv);
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::Inter16x16;
		mb.ref_idx[0][0] = r;
		mb.mvd[0][0][0] = [mv[0] - mvp[0], mv[1] - mvp[1]];
		let plane = &mut self.pic.planes[0];
		let mut total = 0;
		for b8 in 0..4 {
			let mut score = 0;
			for blk in 4 * b8..4 * b8 + 4 {
				let at = raster(blk);
				let w = residual(self.src, plane, 0, x0 + 4 * (at % 4), y0 + 4 * (at / 4));
				mb.total[at] = quant4x4(&w, self.qp, 0, false, &mut mb.luma[blk]);
				score += decimate_score(&mb.luma[blk]);
			}
			total += score;
			if score >= 4 {
				mb.cbp |= 1 << b8;
			}
		}
		if total < 6 {
			mb.cbp = 0;
		}
		for blk in 0..16 {
			let at = raster(blk);
			if mb.cbp & (1 << (blk / 4)) == 0 {
				mb.luma[blk] = [0; 16];
				mb.total[at] = 0;
			} else if mb.total[at] > 0 {
				let mut d = [0; 16];
				transform::scale(&mb.luma[blk], 0, self.qp, None, &FLAT_4X4, &mut d)?;
				add(plane, x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
			}
		}
		self.chroma_residual(addr, &mut mb, false)?;
		Ok(mb)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn motion(n: usize) -> Motion {
		let mut motion = Motion::new();
		motion.reset(n);
		motion
	}

	fn set(motion: &mut Motion, n: usize, r: i8, mv: [i16; 2]) {
		motion.intra[n] = false;
		motion.mv[n][0] = [mv; 16];
		motion.ref_idx[n][0] = [r; 4];
	}

	/// The predictor's rules (8.4.1.3.1): one neighbour sharing the reference wins, otherwise
	/// the median; A alone stands in for B and C.
	#[test]
	fn predicts_vectors() {
		let around = Around {
			a: Some(0),
			b: Some(1),
			c: Some(2),
			d: None,
		};
		let mut m = motion(3);
		set(&mut m, 0, 0, [4, 0]);
		set(&mut m, 1, 0, [8, -4]);
		set(&mut m, 2, 0, [-4, 12]);
		assert_eq!(mvp(&m, &around, 0), [4, 0]);
		set(&mut m, 1, 1, [8, -4]);
		set(&mut m, 2, 1, [-4, 12]);
		assert_eq!(mvp(&m, &around, 0), [4, 0]);
		assert_eq!(mvp(&m, &around, 1), [4, 0], "two match: the median");
		m.intra[2] = true;
		assert_eq!(mvp(&m, &around, 1), [8, -4], "only B matches");
		let alone = Around {
			a: Some(0),
			b: None,
			c: None,
			d: None,
		};
		assert_eq!(mvp(&m, &alone, 0), [4, 0]);
		// C unavailable takes D.
		let left = Around {
			a: Some(0),
			b: Some(1),
			c: None,
			d: Some(2),
		};
		set(&mut m, 2, 0, [-4, 12]);
		assert_eq!(mvp(&m, &left, 0), [4, 0]);
	}

	/// `P_Skip` holds still at the picture's edges and beside a still neighbour.
	#[test]
	fn skips_still() {
		let mut m = motion(3);
		set(&mut m, 0, 0, [4, 4]);
		set(&mut m, 1, 0, [4, 4]);
		set(&mut m, 2, 0, [4, 4]);
		let edge = Around {
			a: None,
			b: Some(1),
			c: Some(2),
			d: None,
		};
		assert_eq!(skip_mv(&m, &edge), [0, 0]);
		let inside = Around {
			a: Some(0),
			b: Some(1),
			c: Some(2),
			d: None,
		};
		assert_eq!(skip_mv(&m, &inside), [4, 4]);
		set(&mut m, 1, 0, [0, 0]);
		assert_eq!(skip_mv(&m, &inside), [0, 0]);
		// A still vector into another reference is not still.
		set(&mut m, 1, 1, [0, 0]);
		assert_eq!(skip_mv(&m, &inside), [4, 4]);
	}

	#[test]
	fn counts_bits() {
		assert_eq!([0, 1, -1, 2, -2, 3].map(se_bits), [1, 3, 3, 5, 5, 5]);
		assert_eq!([ref_bits(0, 1), ref_bits(1, 2), ref_bits(2, 3)], [0, 1, 3]);
	}
}
