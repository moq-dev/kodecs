//! Intra macroblock analysis: each prediction mode's cost by SATD, then the chosen mode's
//! residual transformed, quantized, and reconstructed into the picture with the decoder's own
//! prediction and inverse transforms, so the reconstruction is what a decoder outputs. The
//! residual coding and bookkeeping here serve [`inter`](super::inter)'s macroblocks too.

use crate::decode::intra::{self, Edges};
use crate::decode::macroblock::{Kind, Mb, raster};
use crate::decode::mc::{Kernels, PAD, Plane};
use crate::decode::picture::Picture;
use crate::decode::state::Mbs;
use crate::decode::tables::chroma_qp;
use crate::decode::transform::{self, FLAT_4X4};
use crate::syntax::Error;

use super::inter::{Partition, Reference};
use super::transform::{decimate_score, forward4x4, quant_chroma_dc, quant_luma_dc, quant4x4, satd4x4, satd16x16};

/// A frame's samples, padded to whole macroblocks by repeating the last column and row.
#[derive(Debug, Default)]
pub struct Source {
	/// Y, Cb, and Cr.
	pub planes: [Vec<u8>; 3],
	/// Each plane's row stride, its padded width.
	pub strides: [usize; 3],
}

impl Source {
	/// The sample at (`x`, `y`) of plane `index` and the samples right of it.
	pub(super) fn row(&self, index: usize, x: usize, y: usize) -> &[u8] {
		&self.planes[index][y * self.strides[index] + x..]
	}
}

/// The index of sample (`x`, `y`) of a picture plane.
pub(super) fn at(plane: &Plane, x: usize, y: usize) -> usize {
	(y + PAD) * plane.stride + x + PAD
}

/// SATD of the `w` by `h` block at (`x`, `y`) of plane `index`, the picture's prediction against
/// the source.
pub(super) fn satd(src: &Source, plane: &Plane, index: usize, x: usize, y: usize, w: usize, h: usize) -> u32 {
	if (w, h) == (16, 16) {
		let pred = &plane.data[at(plane, x, y)..];
		return satd16x16(src.row(index, x, y), src.strides[index], pred, plane.stride);
	}
	let mut sum = 0;
	for by in (0..h).step_by(4) {
		for bx in (0..w).step_by(4) {
			sum += satd4x4(
				src.row(index, x + bx, y + by),
				src.strides[index],
				&plane.data[at(plane, x + bx, y + by)..],
				plane.stride,
			);
		}
	}
	sum
}

/// The forward transform of the 4x4 residual at (`x`, `y`) of plane `index`: the source less
/// the prediction in the picture.
pub(super) fn residual(src: &Source, plane: &Plane, index: usize, x: usize, y: usize) -> [i32; 16] {
	let mut r = [0i32; 16];
	for j in 0..4 {
		let s = src.row(index, x, y + j);
		let p = &plane.data[at(plane, x, y + j)..];
		for i in 0..4 {
			r[4 * j + i] = i32::from(s[i]) - i32::from(p[i]);
		}
	}
	forward4x4(&r)
}

/// Adds a scaled 4x4 block's inverse transform to the prediction at (`x`, `y`) of `plane`.
pub(super) fn add(plane: &mut Plane, x: usize, y: usize, d: &[i32; 16]) {
	let (stride, start) = (plane.stride, at(plane, x, y));
	transform::add4x4(d, &mut plane.data[start..], stride);
}

/// `ue(v)`'s length for `value`.
pub(super) fn ue_bits(value: u32) -> u32 {
	2 * (32 - (value + 1).leading_zeros()) - 1
}

/// What coding one picture's macroblocks needs.
pub struct Coder<'a> {
	/// The frame being coded.
	pub src: &'a Source,
	/// Its reconstruction, which prediction reads.
	pub pic: &'a mut Picture,
	/// The macroblocks coded so far, for prediction and the deblocking filter.
	pub mbs: &'a mut Mbs,
	/// `QPY`.
	pub qp: i32,
	/// The weight of a bit against a unit of SATD.
	pub lambda: u32,
	/// The pictures a P picture predicts from, `RefPicList0` in order; none in an I picture.
	pub refs: &'a [Reference],
	/// The motion compensation kernels.
	pub kernels: &'a Kernels,
	/// The level's motion vector range in quarter samples, horizontal then vertical, inclusive.
	pub mv_range: [(i32, i32); 2],
}

/// The neighbours A, B, C, and D (6.4.9) of a macroblock, by address, where in the picture: one
/// slice holds it all.
#[derive(Debug, Clone, Copy)]
pub(super) struct Around {
	pub a: Option<usize>,
	pub b: Option<usize>,
	pub c: Option<usize>,
	pub d: Option<usize>,
}

impl Around {
	/// Which neighbours intra prediction may read, as [`Edges`] takes them.
	fn edges(&self) -> Edges {
		Edges {
			left: self.a.is_some(),
			top: self.b.is_some(),
			top_left: self.d.is_some(),
			top_right: false,
		}
	}
}

impl Coder<'_> {
	pub(super) fn around(&self, addr: usize) -> Around {
		let width = self.mbs.width;
		let x = addr % width;
		Around {
			a: (x > 0).then(|| addr - 1),
			b: addr.checked_sub(width),
			c: (x + 1 < width).then(|| addr.checked_sub(width - 1)).flatten(),
			d: (x > 0).then(|| addr.checked_sub(width + 1)).flatten(),
		}
	}

	/// The top-left luma sample of macroblock `addr`.
	pub(super) fn origin(&self, addr: usize) -> (usize, usize) {
		(16 * (addr % self.mbs.width), 16 * (addr / self.mbs.width))
	}

	/// Chooses macroblock `addr`'s prediction, codes its residual, and reconstructs it, failing
	/// with `Range` where a coefficient leaves the range the decoder scales, which `I_PCM` codes
	/// instead.
	pub fn code(&mut self, addr: usize) -> Result<Mb, Error> {
		let best16 = self.best16(addr);
		let around = self.around(addr);
		let mut mb = match self.intra4x4(addr, &around, best16.0)? {
			Some(mb) => mb,
			None => self.intra16x16(addr, best16.1)?,
		};
		self.chroma(addr, &mut mb)?;
		Ok(mb)
	}

	/// The cheapest Intra 16x16 prediction of macroblock `addr`, by SATD, and its mode.
	pub(super) fn best16(&mut self, addr: usize) -> (u32, u8) {
		let edges = self.around(addr).edges();
		let (x0, y0) = self.origin(addr);
		let mut best = (u32::MAX, 0);
		for mode in 0..4 {
			if intra::pred16x16(&mut self.pic.planes[0], x0, y0, mode, edges).is_ok() {
				let cost = satd(self.src, &self.pic.planes[0], 0, x0, y0, 16, 16);
				best = best.min((cost, mode));
			}
		}
		best
	}

	/// Codes the luma of macroblock `addr` as `I_NxN`, each 4x4 block predicted with its
	/// cheapest mode and reconstructed before the next, or stops with `None` once its cost
	/// reaches `limit`, what another prediction costs.
	pub(super) fn intra4x4(&mut self, addr: usize, around: &Around, limit: u32) -> Result<Option<Mb>, Error> {
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::INxN;
		// x264's estimate of what coding sixteen modes and their residuals costs over one.
		let mut cost = 24 * self.lambda;
		let mut modes = [2u8; 16];
		let mode_of = |mbs: &Mbs, n: usize, at: usize| Some(if mbs.i_nxn[n] { mbs.modes[n][at] } else { 2 });
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| n.is_some());
		for blk in 0..16 {
			let at = raster(blk);
			let (bx, by) = (at % 4, at / 4);
			let a = if bx > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| mode_of(self.mbs, a, 3 + 4 * by))
			};
			let b = if by > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| mode_of(self.mbs, b, 12 + bx))
			};
			let predicted = intra::predicted4x4(a, b);
			let edges = Edges::block(blk, 1, neighbours);
			let (x, y) = (x0 + 4 * bx, y0 + 4 * by);
			let plane = &mut self.pic.planes[0];
			let mut best = (u32::MAX, 2);
			for mode in 0..9 {
				if intra::pred4x4(plane, x, y, mode, edges).is_ok() {
					let bits = if mode == predicted { 1 } else { 4 };
					let c = satd(self.src, plane, 0, x, y, 4, 4) + bits * self.lambda;
					best = best.min((c, mode));
				}
			}
			let mode = best.1;
			cost += best.0;
			if cost >= limit {
				return Ok(None);
			}
			modes[at] = mode;
			mb.rem_modes[blk] = match mode {
				_ if mode == predicted => -1,
				_ if mode < predicted => mode as i8,
				_ => mode as i8 - 1,
			};
			intra::pred4x4(plane, x, y, mode, edges)?;
			let w = residual(self.src, plane, 0, x, y);
			mb.total[at] = quant4x4(&w, self.qp, 0, true, &mut mb.luma[blk]);
			if mb.total[at] > 0 {
				mb.cbp |= 1 << (blk / 4);
				let mut d = [0; 16];
				transform::scale(&mb.luma[blk], 0, self.qp, None, &FLAT_4X4, &mut d)?;
				add(plane, x, y, &d);
			}
		}
		self.mbs.modes[addr] = modes;
		Ok(Some(mb))
	}

	/// Codes the luma of macroblock `addr` as Intra 16x16 with `mode`.
	pub(super) fn intra16x16(&mut self, addr: usize, mode: u8) -> Result<Mb, Error> {
		let edges = self.around(addr).edges();
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::I16x16(mode);
		let plane = &mut self.pic.planes[0];
		intra::pred16x16(plane, x0, y0, mode, edges)?;
		let mut dc = [0; 16];
		for blk in 0..16 {
			let at = raster(blk);
			let w = residual(self.src, plane, 0, x0 + 4 * (at % 4), y0 + 4 * (at / 4));
			dc[at] = w[0];
			mb.total[at] = quant4x4(&w, self.qp, 1, true, &mut mb.luma[blk]);
		}
		if mb.total[..16].iter().any(|&t| t > 0) {
			mb.cbp = 15;
		}
		quant_luma_dc(&dc, self.qp, &mut mb.dc);
		transform::luma_dc(&mb.dc, self.qp, FLAT_4X4[0], &mut dc)?;
		for blk in 0..16 {
			let at = raster(blk);
			if dc[at] == 0 && mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 1, self.qp, Some(dc[at]), &FLAT_4X4, &mut d)?;
			add(plane, x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(mb)
	}

	/// Chooses both chroma blocks' intra prediction by their summed SATD, then codes and
	/// reconstructs their residuals.
	pub(super) fn chroma(&mut self, addr: usize, mb: &mut Mb) -> Result<(), Error> {
		let edges = self.around(addr).edges();
		let (x0, y0) = self.origin(addr);
		let (x0, y0) = (x0 / 2, y0 / 2);
		let mut best = (u32::MAX, 0);
		for mode in 0..4 {
			let mut cost = ue_bits(mode.into()) * self.lambda;
			for c in 1..3 {
				if intra::pred_chroma(&mut self.pic.planes[c], x0, y0, mode, edges).is_err() {
					cost = u32::MAX;
					break;
				}
				cost += satd(self.src, &self.pic.planes[c], c, x0, y0, 8, 8);
			}
			best = best.min((cost, mode));
		}
		mb.chroma_mode = best.1;
		for c in 1..3 {
			intra::pred_chroma(&mut self.pic.planes[c], x0, y0, mb.chroma_mode, edges)?;
		}
		self.chroma_residual(addr, mb, true)
	}

	/// Codes and reconstructs both chroma residuals against the prediction already in the
	/// picture. An inter macroblock drops a component's AC blocks when they score under 7 to
	/// [`decimate_score`], as x264 does.
	pub(super) fn chroma_residual(&mut self, addr: usize, mb: &mut Mb, intra: bool) -> Result<(), Error> {
		let (x0, y0) = self.origin(addr);
		let (x0, y0) = (x0 / 2, y0 / 2);
		let qpc = chroma_qp(self.qp);
		let mut chroma = 0;
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			let mut dc = [0; 4];
			let mut score = 0;
			for (blk, dc) in dc.iter_mut().enumerate() {
				let w = residual(self.src, plane, 1 + c, x0 + 4 * (blk % 2), y0 + 4 * (blk / 2));
				*dc = w[0];
				let ac = &mut mb.chroma_ac[c][blk];
				mb.total[16 + 4 * c + blk] = quant4x4(&w, qpc, 1, intra, ac);
				if !intra {
					score += decimate_score(&ac[..15]);
				}
			}
			if !intra && score < 7 {
				mb.chroma_ac[c] = [[0; 16]; 4];
				mb.total[16 + 4 * c..20 + 4 * c].fill(0);
			}
			if mb.total[16 + 4 * c..20 + 4 * c].iter().any(|&t| t > 0) {
				chroma = 2;
			}
			if quant_chroma_dc(&dc, qpc, intra, &mut mb.chroma_dc[c]) > 0 {
				chroma = chroma.max(1);
			}
		}
		mb.cbp |= chroma << 4;
		if chroma == 0 {
			return Ok(());
		}
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, FLAT_4X4[0])?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let mut d = [0; 16];
				transform::scale(&mb.chroma_ac[c][blk], 1, qpc, Some(dc), &FLAT_4X4, &mut d)?;
				add(plane, x0 + 4 * (blk % 2), y0 + 4 * (blk / 2), &d);
			}
		}
		Ok(())
	}

	/// Codes macroblock `addr` as `I_PCM`, its source samples copied into the picture.
	pub fn pcm(&mut self, addr: usize) -> Mb {
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::Pcm;
		mb.total = [16; 24];
		let mut n = 0;
		for (index, size) in [(0, 16), (1, 8), (2, 8)] {
			let (x, y) = if index == 0 { (x0, y0) } else { (x0 / 2, y0 / 2) };
			let plane = &mut self.pic.planes[index];
			for row in 0..size {
				let samples = &self.src.row(index, x, y + row)[..size];
				mb.pcm[n..n + size].copy_from_slice(samples);
				let start = at(plane, x, y + row);
				plane.data[start..start + size].copy_from_slice(samples);
				n += size;
			}
		}
		mb
	}

	/// Records what later macroblocks, the deblocking filter, and later pictures read of
	/// macroblock `addr`: `motion` is an inter one's, `None` for an intra one.
	pub fn store(&mut self, addr: usize, mb: &Mb, motion: Option<Partition>) {
		let mbs = &mut *self.mbs;
		mbs.i_nxn[addr] = mb.kind == Kind::INxN;
		mbs.skip[addr] = mb.kind == Kind::Skip;
		mbs.qp[addr] = if mb.kind == Kind::Pcm { 0 } else { self.qp as i8 };
		mbs.total[addr] = mb.total;
		mbs.coded[addr] = (0..16).fold(0, |coded, blk| coded | u16::from(mb.total[blk] > 0) << blk);
		mbs.cbp[addr] = if mb.kind == Kind::Pcm { 0x2f } else { mb.cbp };
		mbs.chroma_mode[addr] = mb.chroma_mode;
		let pic = &mut self.pic.motion;
		pic.intra[addr] = motion.is_none();
		let (ref_idx, mv, id) = match motion {
			Some(Partition { r, mv }) => (r as i8, [mv[0] as i16, mv[1] as i16], self.refs[usize::from(r)].id),
			None => (-1, [0, 0], 0),
		};
		pic.mv[addr] = [[mv; 16], [[0; 2]; 16]];
		pic.ref_idx[addr] = [[ref_idx; 4], [-1; 4]];
		pic.refs[addr] = [[id; 4], [0; 4]];
	}
}
