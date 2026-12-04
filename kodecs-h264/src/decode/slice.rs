//! Slice data (7.3.4): each macroblock parsed, predicted, and reconstructed into the picture.

use super::intra::{self, Edges};
use super::macroblock::{self, Context, Kind, Mb, raster};
use super::mc::{self, Kernels, PAD, Plane};
use super::picture::Picture;
use super::refs::Ref;
use super::state::Mbs;
use super::tables::chroma_qp;
use super::transform;
use crate::syntax::{BitReader, Error};

/// Each motion vector component's range in quarter samples: horizontal [-2048, 2047.75] and
/// vertical [-512, 511.75] luma samples, the widest of any level (Table A-1).
const MV_RANGE: [(i32, i32); 2] = [(-8192, 8191), (-2048, 2047)];

/// What decoding a slice's macroblocks needs.
pub struct Slice<'a> {
	/// The kernel table.
	pub kernels: &'a Kernels,
	/// The picture being decoded.
	pub pic: &'a mut Picture,
	/// The picture's per-macroblock state.
	pub mbs: &'a mut Mbs,
	/// `RefPicList0`, `None` where the list holds no picture.
	pub refs: &'a [Option<Ref>],
	/// A P slice, rather than an I slice.
	pub p: bool,
	/// The slice's index into the picture's deblocking parameters.
	pub index: u32,
	/// `first_mb_in_slice`.
	pub first: usize,
	/// `PicHeightInMbs`.
	pub height: usize,
	/// `SliceQPY`.
	pub qp: i32,
	/// `constrained_intra_pred_flag`.
	pub constrained: bool,
	/// `chroma_qp_index_offset` and `second_chroma_qp_index_offset`.
	pub chroma_qp_offset: [i32; 2],
}

/// The macroblocks around the current one, by address, where available (6.4.9).
#[derive(Debug, Clone, Copy)]
struct Around {
	addr: usize,
	a: Option<usize>,
	b: Option<usize>,
	c: Option<usize>,
	d: Option<usize>,
}

/// The current macroblock's motion so far: each 4x4 block's vector, raster order, and each 8x8
/// block's reference index.
#[derive(Debug, Clone, Copy)]
struct Motion {
	mv: [[i32; 2]; 16],
	ref_idx: [i8; 4],
}

/// `luma4x4BlkIdx` of the 4x4 block at (`x`, `y`) (6.4.13.1).
fn blk_index(x: usize, y: usize) -> usize {
	8 * (y / 2) + 4 * (x / 2) + 2 * (y % 2) + (x % 2)
}

/// The 8x8 block holding the 4x4 block at (`x`, `y`).
fn part8(x: usize, y: usize) -> usize {
	x / 2 + 2 * (y / 2)
}

impl Slice<'_> {
	/// Decodes the slice data after the header in `r`, from macroblock `first`, returning the
	/// address after its last macroblock.
	pub fn decode(&mut self, r: &mut BitReader) -> Result<usize, Error> {
		let width = self.mbs.width;
		let total = width * self.height;
		let mut addr = self.first;
		let mut mb = Mb::new();
		loop {
			if self.p {
				let run = r.read_ue()? as usize;
				if run > total - addr {
					return Err(Error::Range);
				}
				for _ in 0..run {
					self.skip(addr)?;
					addr += 1;
				}
				if run > 0 && !r.more_data() {
					break;
				}
			}
			if addr >= total {
				return Err(Error::Range);
			}
			let around = self.around(addr);
			let ctx = self.context(&around);
			macroblock::parse(r, &ctx, &mut mb)?;
			self.reconstruct(&around, &mb)?;
			addr += 1;
			if !r.more_data() {
				break;
			}
		}
		Ok(addr)
	}

	/// The neighbours of macroblock `addr` within the slice.
	fn around(&self, addr: usize) -> Around {
		let width = self.mbs.width;
		let (x, first) = (addr % width, self.first);
		let inside = |n: Option<usize>| n.filter(|&n| n >= first);
		Around {
			addr,
			a: inside((x > 0).then(|| addr - 1)),
			b: inside(addr.checked_sub(width)),
			c: inside((x + 1 < width).then(|| addr.checked_sub(width - 1)).flatten()),
			d: inside((x > 0).then(|| addr.checked_sub(width + 1)).flatten()),
		}
	}

	/// The neighbours' coefficient counts for parsing.
	fn context(&self, around: &Around) -> Context {
		let mut left = [-1i8; 8];
		let mut top = [-1i8; 8];
		if let Some(a) = around.a {
			let t = &self.mbs.total[a];
			for y in 0..4 {
				left[y] = t[3 + 4 * y] as i8;
			}
			for c in 0..2 {
				for y in 0..2 {
					left[4 + 2 * c + y] = t[16 + 4 * c + 1 + 2 * y] as i8;
				}
			}
		}
		if let Some(b) = around.b {
			let t = &self.mbs.total[b];
			for x in 0..4 {
				top[x] = t[12 + x] as i8;
			}
			for c in 0..2 {
				for x in 0..2 {
					top[4 + 2 * c + x] = t[16 + 4 * c + 2 + x] as i8;
				}
			}
		}
		Context {
			p: self.p,
			refs: self.refs.len() as u8,
			left,
			top,
		}
	}

	/// Whether intra prediction may read macroblock `n` (8.3.1.2 and its kin).
	fn intra_ok(&self, n: Option<usize>) -> bool {
		n.is_some_and(|n| !self.constrained || self.mbs.intra[n])
	}

	/// Records what the neighbours and the deblocking filter need of macroblock `addr`.
	fn store(&mut self, addr: usize, kind: Kind, qp: i32, total: &[u8; 24], motion: &Motion, ids: [u64; 4]) {
		let mbs = &mut *self.mbs;
		mbs.slice[addr] = self.index;
		mbs.intra[addr] = kind.intra();
		mbs.i4x4[addr] = kind == Kind::I4x4;
		mbs.skip[addr] = kind == Kind::PSkip;
		mbs.qp[addr] = if kind == Kind::Pcm { 0 } else { qp as i8 };
		mbs.total[addr] = *total;
		let mut coded = 0u16;
		for (blk, &t) in total[..16].iter().enumerate() {
			coded |= u16::from(t > 0) << blk;
		}
		mbs.coded[addr] = coded;
		for (out, mv) in mbs.mv[addr].iter_mut().zip(motion.mv) {
			*out = [mv[0] as i16, mv[1] as i16];
		}
		mbs.ref_idx[addr] = motion.ref_idx;
		mbs.refs[addr] = ids;
	}

	/// Decodes a `P_Skip` macroblock (8.4.1.1).
	fn skip(&mut self, addr: usize) -> Result<(), Error> {
		let around = self.around(addr);
		let mut motion = Motion {
			mv: [[0; 2]; 16],
			ref_idx: [-1; 4],
		};
		let a = self.motion_at(&around, &motion, -1, 0, 0);
		let b = self.motion_at(&around, &motion, 0, -1, 0);
		let zero = match (a, b) {
			(None, _) | (_, None) => true,
			(Some(a), Some(b)) => (a.0 == 0 && a.1 == [0, 0]) || (b.0 == 0 && b.1 == [0, 0]),
		};
		let mv = if zero {
			[0, 0]
		} else {
			self.mvp(&around, &motion, 0, 0, 4, 0, Shape::Other)
		};
		check_mv(mv)?;
		motion.mv = [mv; 16];
		motion.ref_idx = [0; 4];
		let id = self.predict(&around, 0, 0, 4, 4, 0, mv)?;
		self.store(addr, Kind::PSkip, self.qp, &[0; 24], &motion, [id; 4]);
		Ok(())
	}

	/// Predicts and reconstructs a parsed macroblock.
	fn reconstruct(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		let addr = around.addr;
		if mb.kind != Kind::Pcm {
			self.qp = (self.qp + mb.qp_delta + 52) % 52;
		}
		let mut motion = Motion {
			mv: [[0; 2]; 16],
			ref_idx: [-1; 4],
		};
		let mut ids = [0u64; 4];
		match mb.kind {
			Kind::Pcm => self.pcm(addr, mb),
			Kind::I4x4 => self.intra4x4(around, mb)?,
			Kind::I16x16(mode) => self.intra16x16(around, mb, mode)?,
			_ => ids = self.inter(around, mb, &mut motion)?,
		}
		if mb.kind.intra() && mb.kind != Kind::Pcm {
			self.chroma_intra(around, mb.chroma_mode)?;
		}
		if mb.kind != Kind::Pcm {
			self.chroma_residual(addr, mb);
		}
		self.store(addr, mb.kind, self.qp, &mb.total, &motion, ids);
		Ok(())
	}

	/// The top-left luma sample of macroblock `addr`.
	fn origin(&self, addr: usize) -> (usize, usize) {
		(16 * (addr % self.mbs.width), 16 * (addr / self.mbs.width))
	}

	/// Copies an `I_PCM` macroblock's samples into the picture.
	fn pcm(&mut self, addr: usize, mb: &Mb) {
		let (x, y) = self.origin(addr);
		let luma = &mut self.pic.planes[0];
		for row in 0..16 {
			let at = (y + row + PAD) * luma.stride + x + PAD;
			luma.data[at..at + 16].copy_from_slice(&mb.pcm[16 * row..16 * row + 16]);
		}
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			for row in 0..8 {
				let at = (y / 2 + row + PAD) * plane.stride + x / 2 + PAD;
				let src = 256 + 64 * c + 8 * row;
				plane.data[at..at + 8].copy_from_slice(&mb.pcm[src..src + 8]);
			}
		}
	}

	/// An `I_NxN` macroblock: each 4x4 block's mode, prediction, and residual in turn (8.3.1).
	fn intra4x4(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		let addr = around.addr;
		let (x0, y0) = self.origin(addr);
		let mut modes = [2u8; 16];
		for blk in 0..16 {
			let at = raster(blk);
			let (x, y) = (at % 4, at / 4);
			// The neighbours' modes, or 2 where they have none (8.3.1.1).
			let a = if x > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| self.mode_of(a, 3 + 4 * y))
			};
			let b = if y > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| self.mode_of(b, 12 + x))
			};
			let predicted = match (a, b) {
				(Some(Some(a)), Some(Some(b))) => a.min(b),
				_ => 2,
			};
			let mode = match mb.rem_modes[blk] {
				-1 => predicted,
				rem if (rem as u8) < predicted => rem as u8,
				rem => rem as u8 + 1,
			};
			modes[at] = mode;

			let edges = Edges {
				left: x > 0 || self.intra_ok(around.a),
				top: y > 0 || self.intra_ok(around.b),
				top_left: match (x > 0, y > 0) {
					(true, true) => true,
					(false, true) => self.intra_ok(around.a),
					(true, false) => self.intra_ok(around.b),
					(false, false) => self.intra_ok(around.d),
				},
				top_right: match (y, x) {
					(0, 3) => self.intra_ok(around.c),
					(0, _) => self.intra_ok(around.b),
					(_, 3) => false,
					_ => blk_index(x + 1, y - 1) < blk,
				},
			};
			intra::pred4x4(&mut self.pic.planes[0], x0 + 4 * x, y0 + 4 * y, mode, edges)?;
			if mb.total[at] > 0 {
				let mut d = [0; 16];
				transform::scale(&mb.luma[blk], 0, self.qp, None, &mut d);
				add(&mut self.pic.planes[0], x0 + 4 * x, y0 + 4 * y, &d);
			}
		}
		self.mbs.modes[addr] = modes;
		Ok(())
	}

	/// `Intra4x4PredMode` of block `at` of neighbour `n` for prediction: `None` when the
	/// neighbour forces DC (inter under constrained intra prediction), 2 when it is not `I_NxN`.
	fn mode_of(&self, n: usize, at: usize) -> Option<u8> {
		if self.constrained && !self.mbs.intra[n] {
			None
		} else if self.mbs.i4x4[n] {
			Some(self.mbs.modes[n][at])
		} else {
			Some(2)
		}
	}

	/// An Intra 16x16 macroblock (8.3.3, 8.5.10).
	fn intra16x16(&mut self, around: &Around, mb: &Mb, mode: u8) -> Result<(), Error> {
		let (x0, y0) = self.origin(around.addr);
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		intra::pred16x16(&mut self.pic.planes[0], x0, y0, mode, edges)?;
		let mut dc = [0; 16];
		transform::luma_dc(&mb.dc, self.qp, &mut dc);
		for blk in 0..16 {
			let at = raster(blk);
			if dc[at] == 0 && mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 1, self.qp, Some(dc[at]), &mut d);
			add(&mut self.pic.planes[0], x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(())
	}

	/// Intra chroma prediction (8.3.4).
	fn chroma_intra(&mut self, around: &Around, mode: u8) -> Result<(), Error> {
		let (x0, y0) = self.origin(around.addr);
		let edges = Edges {
			left: self.intra_ok(around.a),
			top: self.intra_ok(around.b),
			top_left: self.intra_ok(around.d),
			top_right: false,
		};
		for c in 1..3 {
			intra::pred_chroma(&mut self.pic.planes[c], x0 / 2, y0 / 2, mode, edges)?;
		}
		Ok(())
	}

	/// Both chroma residuals (8.5.11).
	fn chroma_residual(&mut self, addr: usize, mb: &Mb) {
		if mb.cbp >> 4 == 0 {
			return;
		}
		let (x0, y0) = self.origin(addr);
		for c in 0..2 {
			let qpc = chroma_qp((self.qp + self.chroma_qp_offset[c]).clamp(0, 51));
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc);
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let mut d = [0; 16];
				transform::scale(&mb.chroma_ac[c][blk], 1, qpc, Some(dc), &mut d);
				add(
					&mut self.pic.planes[1 + c],
					x0 / 2 + 4 * (blk % 2),
					y0 / 2 + 4 * (blk / 2),
					&d,
				);
			}
		}
	}

	/// An inter macroblock: each partition's motion vector, its prediction, then the luma
	/// residual (8.4). Returns each 8x8 block's reference picture id.
	fn inter(&mut self, around: &Around, mb: &Mb, motion: &mut Motion) -> Result<[u64; 4], Error> {
		let mut ids = [0u64; 4];
		// Each partition as (x, y, w, h) in 4x4 blocks, its reference index, its mvd, and its
		// shape for directional prediction.
		let mut parts = [Part::default(); 16];
		let mut n = 0;
		match mb.kind {
			Kind::P16x16 => {
				parts[0] = Part::new(0, 0, 4, 4, mb.ref_idx[0], mb.mvd[0][0], Shape::Other);
				n = 1;
			}
			Kind::P16x8 => {
				for (i, part) in parts.iter_mut().take(2).enumerate() {
					*part = Part::new(0, 2 * i, 4, 2, mb.ref_idx[i], mb.mvd[i][0], Shape::Wide(i));
				}
				n = 2;
			}
			Kind::P8x16 => {
				for (i, part) in parts.iter_mut().take(2).enumerate() {
					*part = Part::new(2 * i, 0, 2, 4, mb.ref_idx[i], mb.mvd[i][0], Shape::Tall(i));
				}
				n = 2;
			}
			_ => {
				for i in 0..4 {
					let (bx, by) = (2 * (i % 2), 2 * (i / 2));
					let r = mb.ref_idx[i];
					for s in 0..macroblock::sub_partitions(mb.sub[i]) {
						let (sx, sy, w, h) = match mb.sub[i] {
							0 => (0, 0, 2, 2),
							1 => (0, s, 2, 1),
							2 => (s, 0, 1, 2),
							_ => (s % 2, s / 2, 1, 1),
						};
						parts[n] = Part::new(bx + sx, by + sy, w, h, r, mb.mvd[i][s], Shape::Other);
						n += 1;
					}
				}
			}
		}
		for &Part {
			x,
			y,
			w,
			h,
			r,
			mvd,
			shape,
		} in &parts[..n]
		{
			let mvp = self.mvp(around, motion, x, y, w, r.into(), shape);
			let mv = [mvp[0] + mvd[0], mvp[1] + mvd[1]];
			check_mv(mv)?;
			for by in y..y + h {
				for bx in x..x + w {
					motion.mv[bx + 4 * by] = mv;
				}
			}
			for by in (y..y + h).step_by(2) {
				for bx in (x..x + w).step_by(2) {
					motion.ref_idx[part8(bx, by)] = r as i8;
				}
			}
			let id = self.predict(around, x, y, w, h, r, mv)?;
			for by in (y..y + h).step_by(2) {
				for bx in (x..x + w).step_by(2) {
					ids[part8(bx, by)] = id;
				}
			}
		}

		let (x0, y0) = self.origin(around.addr);
		for blk in 0..16 {
			let at = raster(blk);
			if mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 0, self.qp, None, &mut d);
			add(&mut self.pic.planes[0], x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(ids)
	}

	/// The motion of the 4x4 block at (`x`, `y`) relative to the current macroblock, which may
	/// lie in a neighbour (6.4.11.7): `None` when unavailable, a reference index of -1 with a
	/// zero vector when intra. `start` is the current partition's first `luma4x4BlkIdx`, before
	/// which the current macroblock's blocks are decoded.
	fn motion_at(&self, around: &Around, motion: &Motion, x: isize, y: isize, start: usize) -> Option<(i32, [i32; 2])> {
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
				return Some((motion.ref_idx[part8(x, y)].into(), motion.mv[x + 4 * y]));
			}
		};
		if self.mbs.intra[n] {
			return Some((-1, [0, 0]));
		}
		let mv = self.mbs.mv[n][bx + 4 * by];
		Some((self.mbs.ref_idx[n][part8(bx, by)].into(), [mv[0].into(), mv[1].into()]))
	}

	/// The motion vector predictor of the partition `w` 4x4 blocks wide at (`x`, `y`) with
	/// reference index `r` (8.4.1.3).
	#[allow(clippy::too_many_arguments, reason = "a partition's geometry and reference")]
	fn mvp(&self, around: &Around, motion: &Motion, x: usize, y: usize, w: usize, r: i32, shape: Shape) -> [i32; 2] {
		let start = blk_index(x, y);
		let (xi, yi) = (x as isize, y as isize);
		let a = self.motion_at(around, motion, xi - 1, yi, start);
		let b = self.motion_at(around, motion, xi, yi - 1, start);
		let c = self
			.motion_at(around, motion, xi + w as isize, yi - 1, start)
			.or_else(|| self.motion_at(around, motion, xi - 1, yi - 1, start));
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

	/// Predicts the partition of `w` by `h` 4x4 blocks at (`x`, `y`) from reference `r` with
	/// motion vector `mv`, luma and chroma (8.4.2), returning the reference's id.
	#[allow(clippy::too_many_arguments, reason = "a partition's geometry and motion")]
	fn predict(
		&mut self,
		around: &Around,
		x: usize,
		y: usize,
		w: usize,
		h: usize,
		r: u8,
		mv: [i32; 2],
	) -> Result<u64, Error> {
		let reference = self
			.refs
			.get(r as usize)
			.and_then(Option::as_ref)
			.ok_or(Error::Reference)?;
		let (x0, y0) = self.origin(around.addr);
		let (lx, ly) = (x0 + 4 * x, y0 + 4 * y);
		let luma = &mut self.pic.planes[0];
		let stride = luma.stride;
		let at = (ly + PAD) * stride + lx + PAD;
		mc::predict(
			self.kernels,
			&mut luma.data[at..],
			stride,
			&reference.pic.planes[0],
			lx,
			ly,
			4 * w,
			4 * h,
			mv[0],
			mv[1],
		);
		for c in 1..3 {
			chroma(
				&mut self.pic.planes[c],
				&reference.pic.planes[c],
				lx / 2,
				ly / 2,
				2 * w,
				2 * h,
				mv,
			);
		}
		Ok(reference.id)
	}
}

/// One motion partition, in 4x4 blocks: its origin and size, `ref_idx_l0`, `mvd_l0`, and shape.
#[derive(Debug, Clone, Copy)]
struct Part {
	x: usize,
	y: usize,
	w: usize,
	h: usize,
	r: u8,
	mvd: [i32; 2],
	shape: Shape,
}

impl Default for Part {
	fn default() -> Self {
		Self::new(0, 0, 0, 0, 0, [0; 2], Shape::Other)
	}
}

impl Part {
	#[allow(clippy::too_many_arguments, reason = "a partition's fields, in order")]
	fn new(x: usize, y: usize, w: usize, h: usize, r: u8, mvd: [i32; 2], shape: Shape) -> Self {
		Self {
			x,
			y,
			w,
			h,
			r,
			mvd,
			shape,
		}
	}
}

/// How a partition's predictor prefers one neighbour (8.4.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
	/// Partition 0 or 1 of a 16x8 macroblock.
	Wide(usize),
	/// Partition 0 or 1 of an 8x16 macroblock.
	Tall(usize),
	/// Any other.
	Other,
}

/// Fails a motion vector outside every level's range.
fn check_mv(mv: [i32; 2]) -> Result<(), Error> {
	for (v, (min, max)) in mv.into_iter().zip(MV_RANGE) {
		if v < min || v > max {
			return Err(Error::Range);
		}
	}
	Ok(())
}

/// Adds a scaled 4x4 block's inverse transform to the prediction at (`x`, `y`) of `plane`.
fn add(plane: &mut Plane, x: usize, y: usize, d: &[i32; 16]) {
	let stride = plane.stride;
	let at = (y + PAD) * stride + x + PAD;
	transform::add4x4(d, &mut plane.data[at..], stride);
}

/// 4:2:0 chroma sample interpolation (8.4.2.2.2): the `w` by `h` block at (`x`, `y`) of `dst`
/// from `src`, displaced by the luma vector `mv`, in eighth chroma samples.
pub(super) fn chroma(dst: &mut Plane, src: &Plane, x: usize, y: usize, w: usize, h: usize, mv: [i32; 2]) {
	let (fx, fy) = (mv[0] & 7, mv[1] & 7);
	let (ix, iy) = (x as i32 + (mv[0] >> 3), y as i32 + (mv[1] >> 3));
	let (maxx, maxy) = (src.width as i32 - 1, src.height as i32 - 1);
	let sample = |sx: i32, sy: i32| -> i32 {
		let (sx, sy) = (sx.clamp(0, maxx) as usize, sy.clamp(0, maxy) as usize);
		src.data[(sy + PAD) * src.stride + sx + PAD].into()
	};
	for by in 0..h {
		let row = (y + by + PAD) * dst.stride + x + PAD;
		for bx in 0..w {
			let (sx, sy) = (ix + bx as i32, iy + by as i32);
			let v = (8 - fx) * (8 - fy) * sample(sx, sy)
				+ fx * (8 - fy) * sample(sx + 1, sy)
				+ (8 - fx) * fy * sample(sx, sy + 1)
				+ fx * fy * sample(sx + 1, sy + 1);
			dst.data[row + bx] = ((v + 32) >> 6) as u8;
		}
	}
}
