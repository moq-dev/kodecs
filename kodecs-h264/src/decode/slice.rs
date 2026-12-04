//! Slice data (7.3.4): each macroblock parsed, predicted, and reconstructed into the picture.

mod cabac;
mod inter;

use super::cabac::Engine;
use super::intra::{self, Edges};
use super::macroblock::{self, Context, Kind, Mb, raster};
use super::mc::{Kernels, PAD, Plane};
use super::picture::Picture;
use super::refs::Ref;
use super::state::Mbs;
use super::tables::chroma_qp;
use super::transform;
use crate::syntax::{BitReader, Error, Level, SliceType, WeightTable};

/// How inter predictions are weighted (8.4.2.3).
#[derive(Debug, Clone, Copy)]
pub enum Weighting<'a> {
	/// Bi-prediction averages, and single-list prediction copies.
	Default,
	/// The slice header's weights.
	Explicit(&'a WeightTable),
	/// Bi-prediction weighted by picture order distance (`weighted_bipred_idc` 2).
	Implicit,
}

/// What decoding a slice's macroblocks needs.
pub struct Slice<'a> {
	/// The kernel table.
	pub kernels: &'a Kernels,
	/// The picture being decoded.
	pub pic: &'a mut Picture,
	/// The picture's per-macroblock state.
	pub mbs: &'a mut Mbs,
	/// `RefPicList0` and `RefPicList1`, `None` where a list holds no picture.
	pub refs: [&'a [Option<Ref>]; 2],
	/// I, P, or B.
	pub kind: SliceType,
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
	/// The current picture's `PicOrderCnt`.
	pub poc: i32,
	/// `direct_spatial_mv_pred_flag`.
	pub direct_spatial: bool,
	/// `direct_8x8_inference_flag`.
	pub direct_8x8: bool,
	/// The level's motion vector range, from [`mv_range`].
	pub mv_range: [(i32, i32); 2],
	/// How predictions are weighted.
	pub weighting: Weighting<'a>,
	/// `mb_qp_delta` of the previous macroblock in the slice, 0 where it had none.
	pub last_qp_delta: i32,
	/// CABAC's `Abs(mvd_lX)` of each 4x4 block of the current macroblock, saturated.
	pub mvd_ctx: [[[u8; 2]; 16]; 2],
	/// CABAC's 8x8 blocks of the current macroblock whose `ref_idx_lX` is above 0, by list.
	pub ref_ctx: [u8; 2],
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

/// The current macroblock's motion so far: each 4x4 block's vector by list, raster order, and
/// each 8x8 block's reference index by list, -1 where unused.
#[derive(Debug, Clone, Copy)]
struct Motion {
	mv: [[[i32; 2]; 16]; 2],
	ref_idx: [[i8; 4]; 2],
}

impl Motion {
	fn new() -> Self {
		Self {
			mv: [[[0; 2]; 16]; 2],
			ref_idx: [[-1; 4]; 2],
		}
	}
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
	/// Fails a motion vector outside the level's range.
	fn check_mv(&self, mv: [i32; 2]) -> Result<(), Error> {
		for (v, (min, max)) in mv.into_iter().zip(self.mv_range) {
			if v < min || v > max {
				return Err(Error::Range);
			}
		}
		Ok(())
	}

	/// Decodes CAVLC slice data after the header in `r`, from macroblock `first`, returning the
	/// address after its last macroblock.
	pub fn decode_cavlc(&mut self, r: &mut BitReader) -> Result<usize, Error> {
		let width = self.mbs.width;
		let total = width * self.height;
		let mut addr = self.first;
		let mut mb = Mb::new();
		let inter = self.kind != SliceType::I;
		loop {
			if inter {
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

	/// Decodes CABAC slice data, which starts at byte `at` of `rbsp` after the header and its
	/// alignment, from macroblock `first`, returning the address after its last macroblock.
	pub fn decode_cabac(&mut self, rbsp: &[u8], at: usize, init_idc: u8) -> Result<usize, Error> {
		let width = self.mbs.width;
		let total = width * self.height;
		let column = if self.kind == SliceType::I {
			0
		} else {
			1 + usize::from(init_idc)
		};
		let mut e = Engine::new(rbsp, at, column, self.qp)?;
		let mut addr = self.first;
		let mut mb = Mb::new();
		self.last_qp_delta = 0;
		loop {
			if addr >= total {
				return Err(Error::Range);
			}
			let around = self.around(addr);
			let skipped = match self.kind {
				SliceType::I => false,
				kind => {
					let offset = if kind == SliceType::B { 24 } else { 11 };
					let inc = [around.a, around.b]
						.into_iter()
						.filter(|n| n.is_some_and(|n| !self.mbs.skip[n]))
						.count();
					e.skip(offset, inc)
				}
			};
			if skipped {
				self.skip(addr)?;
			} else {
				self.parse_cabac(&mut e, &around, &mut mb)?;
				self.reconstruct(&around, &mb)?;
			}
			addr += 1;
			if e.terminate() {
				break;
			}
		}
		e.finish()?;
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

	/// The neighbours' coefficient counts for CAVLC parsing.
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
		let refs = |l: usize| self.refs[l].len() as u8;
		Context {
			p: self.kind != SliceType::I,
			b: self.kind == SliceType::B,
			refs: [refs(0), refs(1)],
			left,
			top,
		}
	}

	/// Whether intra prediction may read macroblock `n` (8.3.1.2 and its kin).
	fn intra_ok(&self, n: Option<usize>) -> bool {
		n.is_some_and(|n| !self.constrained || self.pic.motion.intra[n])
	}

	/// Records what the neighbours, the deblocking filter, and later pictures need of macroblock
	/// `addr`.
	fn store(&mut self, addr: usize, mb: &Mb, qp: i32, motion: &Motion) {
		let kind = mb.kind;
		let mbs = &mut *self.mbs;
		mbs.slice[addr] = self.index;
		mbs.i4x4[addr] = kind == Kind::I4x4;
		mbs.skip[addr] = kind == Kind::Skip;
		mbs.direct[addr] = kind == Kind::Direct;
		mbs.qp[addr] = if kind == Kind::Pcm { 0 } else { qp as i8 };
		mbs.total[addr] = mb.total;
		let mut coded = 0u16;
		for (blk, &t) in mb.total[..16].iter().enumerate() {
			coded |= u16::from(t > 0) << blk;
		}
		mbs.coded[addr] = coded;
		let (cbp, chroma_mode, dc_coded) = match kind {
			Kind::Pcm => (0x2f, 0, 7),
			Kind::Skip => (0, 0, 0),
			Kind::I4x4 | Kind::I16x16(_) => (mb.cbp, mb.chroma_mode, mb.dc_coded),
			_ => (mb.cbp, 0, mb.dc_coded),
		};
		mbs.cbp[addr] = cbp;
		mbs.chroma_mode[addr] = chroma_mode;
		mbs.dc_coded[addr] = dc_coded;
		mbs.mvd[addr] = self.mvd_ctx;
		mbs.ref_ctx[addr] = self.ref_ctx;

		let pic = &mut self.pic.motion;
		pic.intra[addr] = kind.intra();
		for l in 0..2 {
			for (out, mv) in pic.mv[addr][l].iter_mut().zip(motion.mv[l]) {
				*out = [mv[0] as i16, mv[1] as i16];
			}
			pic.ref_idx[addr][l] = motion.ref_idx[l];
			for b8 in 0..4 {
				let r = motion.ref_idx[l][b8];
				pic.refs[addr][l][b8] = if r < 0 {
					0
				} else {
					self.refs[l]
						.get(r as usize)
						.and_then(Option::as_ref)
						.map_or(0, |r| r.id)
				};
			}
		}
	}

	/// Decodes a skipped macroblock: `P_Skip` (8.4.1.1) or `B_Skip` (8.4.1.2).
	fn skip(&mut self, addr: usize) -> Result<(), Error> {
		let around = self.around(addr);
		let mut motion = Motion::new();
		if self.kind == SliceType::B {
			let mut spatial = None;
			for b8 in 0..4 {
				self.direct(&around, &mut motion, b8, &mut spatial)?;
			}
			self.predict_direct(addr, &motion, [true; 4])?;
		} else {
			let a = self.motion_at(&around, &motion, 0, -1, 0, 0);
			let b = self.motion_at(&around, &motion, 0, 0, -1, 0);
			let zero = match (a, b) {
				(None, _) | (_, None) => true,
				(Some(a), Some(b)) => (a.0 == 0 && a.1 == [0, 0]) || (b.0 == 0 && b.1 == [0, 0]),
			};
			let mv = if zero {
				[0, 0]
			} else {
				self.mvp(&around, &motion, 0, 0, 0, 4, 0, Shape::Other)
			};
			self.check_mv(mv)?;
			motion.mv[0] = [mv; 16];
			motion.ref_idx[0] = [0; 4];
			self.predict(addr, 0, 0, 4, 4, [0, -1], [mv, [0, 0]])?;
		}
		self.mvd_ctx = [[[0; 2]; 16]; 2];
		self.ref_ctx = [0; 2];
		self.last_qp_delta = 0;
		self.store(addr, &Mb::new(), self.qp, &motion);
		Ok(())
	}

	/// Predicts and reconstructs a parsed macroblock.
	fn reconstruct(&mut self, around: &Around, mb: &Mb) -> Result<(), Error> {
		let addr = around.addr;
		if mb.kind != Kind::Pcm {
			self.qp = (self.qp + mb.qp_delta + 52) % 52;
		}
		self.last_qp_delta = mb.qp_delta;
		let mut motion = Motion::new();
		match mb.kind {
			Kind::Pcm => self.pcm(addr, mb),
			Kind::I4x4 => self.intra4x4(around, mb)?,
			Kind::I16x16(mode) => self.intra16x16(around, mb, mode)?,
			_ => self.inter(around, mb, &mut motion)?,
		}
		if mb.kind.intra() && mb.kind != Kind::Pcm {
			self.chroma_intra(around, mb.chroma_mode)?;
		}
		if mb.kind != Kind::Pcm {
			self.chroma_residual(addr, mb)?;
		}
		self.store(addr, mb, self.qp, &motion);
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
				transform::scale(&mb.luma[blk], 0, self.qp, None, &mut d)?;
				add(&mut self.pic.planes[0], x0 + 4 * x, y0 + 4 * y, &d);
			}
		}
		self.mbs.modes[addr] = modes;
		Ok(())
	}

	/// `Intra4x4PredMode` of block `at` of neighbour `n` for prediction: `None` when the
	/// neighbour forces DC (inter under constrained intra prediction), 2 when it is not `I_NxN`.
	fn mode_of(&self, n: usize, at: usize) -> Option<u8> {
		if self.constrained && !self.pic.motion.intra[n] {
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
		transform::luma_dc(&mb.dc, self.qp, &mut dc)?;
		for blk in 0..16 {
			let at = raster(blk);
			if dc[at] == 0 && mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 1, self.qp, Some(dc[at]), &mut d)?;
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
	fn chroma_residual(&mut self, addr: usize, mb: &Mb) -> Result<(), Error> {
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let (x0, y0) = self.origin(addr);
		for c in 0..2 {
			let qpc = chroma_qp((self.qp + self.chroma_qp_offset[c]).clamp(0, 51));
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc)?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let mut d = [0; 16];
				transform::scale(&mb.chroma_ac[c][blk], 1, qpc, Some(dc), &mut d)?;
				add(
					&mut self.pic.planes[1 + c],
					x0 / 2 + 4 * (blk % 2),
					y0 / 2 + 4 * (blk / 2),
					&d,
				);
			}
		}
		Ok(())
	}

	/// The luma residual of an inter macroblock.
	fn inter_residual(&mut self, addr: usize, mb: &Mb) -> Result<(), Error> {
		let (x0, y0) = self.origin(addr);
		for blk in 0..16 {
			let at = raster(blk);
			if mb.total[at] == 0 {
				continue;
			}
			let mut d = [0; 16];
			transform::scale(&mb.luma[blk], 0, self.qp, None, &mut d)?;
			add(&mut self.pic.planes[0], x0 + 4 * (at % 4), y0 + 4 * (at / 4), &d);
		}
		Ok(())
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

/// Each motion vector component's range in quarter samples: horizontal [-2048, 2047.75] and
/// vertical [-512, 511.75] luma samples, the widest of any level (Table A-1).
/// The motion vector range of a level, horizontal then vertical, in quarter samples (Table A-1,
/// A.3.1): levels 6 and up widen both axes to [-8192, 8191.75] samples. Below, levels 3.1 and up
/// set the vertical range, which lower levels narrow but the decoder doesn't hold them to.
pub fn mv_range(level: Level) -> [(i32, i32); 2] {
	match level {
		Level::L6 | Level::L6_1 | Level::L6_2 => [(-32768, 32767); 2],
		_ => [(-8192, 8191), (-2048, 2047)],
	}
}

/// Adds a scaled 4x4 block's inverse transform to the prediction at (`x`, `y`) of `plane`.
fn add(plane: &mut Plane, x: usize, y: usize, d: &[i32; 16]) {
	let stride = plane.stride;
	let at = (y + PAD) * stride + x + PAD;
	transform::add4x4(d, &mut plane.data[at..], stride);
}
