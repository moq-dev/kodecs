//! The CABAC macroblock layer (7.3.5 with `entropy_coding_mode_flag` set): each syntax
//! element's context from the neighbouring macroblocks (9.3.3.1.1), parsed into an [`Mb`].

use super::{Around, RASTER, Slice, fill, part8};
use crate::decode::cabac::{Cat, Engine};
use crate::decode::macroblock::{Kind, Mb, b_mb_type, b_sub_mb_type, partitions, raster, sub_partitions};
use crate::syntax::{Error, SliceType};

impl Slice<'_> {
	/// Parses `macroblock_layer()` of a macroblock that isn't skipped into `mb`, leaving the
	/// motion syntax's contexts for its neighbours in `mvd_ctx` and `ref_ctx`.
	pub(super) fn parse_cabac(&mut self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		mb.reset();
		self.mvd_ctx = [[[0; 2]; 16]; 2];
		self.ref_ctx = [0; 2];
		let mbs = &*self.mbs;
		let count = |f: &dyn Fn(usize) -> bool| [around.a, around.b].into_iter().flatten().filter(|&n| f(n)).count();
		let transform_context = count(&|n| mbs.transform_8x8[n]);
		let intra_type = match self.kind {
			SliceType::I => Some(e.mb_type_i(3, count(&|n| !mbs.neighbours[n].i_nxn))),
			SliceType::P => match e.mb_type_p() {
				Some(t) => {
					mb.kind = match t {
						0 => Kind::Inter16x16,
						1 => Kind::Inter16x8,
						2 => Kind::Inter8x16,
						_ => Kind::Inter8x8 { ref0: false },
					};
					None
				}
				None => Some(e.mb_type_i(17, 0)),
			},
			_ => match e.mb_type_b(count(&|n| !mbs.neighbours[n].skip && !mbs.neighbours[n].direct)) {
				Some(0) => {
					mb.kind = Kind::Direct;
					mb.pred = [0; 4];
					None
				}
				Some(22) => {
					mb.kind = Kind::Inter8x8 { ref0: false };
					None
				}
				Some(t) => {
					let (kind, pred) = b_mb_type(t);
					mb.kind = kind;
					mb.pred = [pred[0], pred[1], 0, 0];
					None
				}
				None => Some(e.mb_type_i(32, 0)),
			},
		};
		match intra_type {
			Some(25) => {
				mb.kind = Kind::Pcm;
				e.pcm(&mut mb.pcm)?;
				mb.total = [16; 24];
				return Ok(());
			}
			Some(t) => {
				if t == 0 {
					mb.kind = Kind::INxN;
					mb.transform_8x8 = self.transform_8x8 && e.transform_8x8(transform_context);
					let blocks = if mb.transform_8x8 { 4 } else { 16 };
					for mode in &mut mb.rem_modes[..blocks] {
						*mode = e.intra_nxn_mode();
					}
				} else {
					let t = (t - 1) as u8;
					mb.kind = Kind::I16x16(t % 4);
					mb.cbp = ((t / 4) % 3) * 16 + if t >= 12 { 15 } else { 0 };
				}
				mb.chroma_mode = e.chroma_mode(count(&|n| mbs.neighbours[n].chroma_mode != 0));
			}
			None => {
				if mb.kind != Kind::Direct {
					self.motion_syntax(e, around, mb)?;
				}
			}
		}

		let i16x16 = matches!(mb.kind, Kind::I16x16(_));
		if !i16x16 {
			let mbs = &*self.mbs;
			let luma = e.cbp_luma(|b8, bins| {
				// A neighbouring 8x8 block counts when it has no coefficients (9.3.3.1.1.4).
				let a = if b8 % 2 == 1 {
					(bins >> (b8 - 1)) & 1 == 0
				} else {
					around.a.is_some_and(|n| (mbs.neighbours[n].cbp >> (b8 + 1)) & 1 == 0)
				};
				let b = if b8 >= 2 {
					(bins >> (b8 - 2)) & 1 == 0
				} else {
					around.b.is_some_and(|n| (mbs.neighbours[n].cbp >> (b8 + 2)) & 1 == 0)
				};
				usize::from(a) + 2 * usize::from(b)
			});
			let chroma = |bin: usize| {
				let cond = |n: Option<usize>| {
					n.is_some_and(|n| {
						let c = mbs.neighbours[n].cbp >> 4;
						if bin == 0 { c != 0 } else { c == 2 }
					})
				};
				usize::from(cond(around.a)) + 2 * usize::from(cond(around.b))
			};
			let chroma = e.cbp_chroma([chroma(0), chroma(1)]);
			mb.cbp = luma | chroma << 4;
			if mb.inter_transform_8x8(self.transform_8x8, self.direct_8x8) {
				mb.transform_8x8 = e.transform_8x8(transform_context);
			}
		}
		if mb.cbp == 0 && !i16x16 {
			return Ok(());
		}
		mb.qp_delta = e.qp_delta(usize::from(self.last_qp_delta != 0))?;
		self.residual_cabac(e, around, mb)
	}

	/// The motion syntax of a partitioned inter macroblock: `mb_pred()` or `sub_mb_pred()`
	/// (7.3.5.1, 7.3.5.2).
	fn motion_syntax(&mut self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		let active = [self.refs[0].len() as u8, self.refs[1].len() as u8];
		// The current macroblock's reference indices by list and 8x8 block, -1 where a block
		// has none yet or doesn't use the list.
		let mut cur = [[-1i8; 4]; 2];
		if let Kind::Inter8x8 { .. } = mb.kind {
			for i in 0..4 {
				if self.kind == SliceType::B {
					let (pred, shape) = b_sub_mb_type(e.sub_mb_type_b());
					mb.pred[i] = pred;
					mb.sub[i] = shape;
				} else {
					mb.sub[i] = e.sub_mb_type_p();
				}
			}
			for l in 0..2 {
				for i in 0..4 {
					if mb.pred[i] & (1 << l) != 0 {
						let r = self.ref_idx_cabac(e, around, &cur, l, 2 * (i % 2), 2 * (i / 2), active[l])?;
						mb.ref_idx[l][i] = r;
						cur[l][i] = r as i8;
					}
				}
			}
			for l in 0..2 {
				for i in 0..4 {
					if mb.pred[i] & (1 << l) == 0 {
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
						mb.mvd[l][i][s] = self.mvd_cabac(e, around, l, (bx + sx, by + sy, w, h))?;
					}
				}
			}
		} else {
			let parts = partitions(mb.kind);
			let geometry = |i: usize| match mb.kind {
				Kind::Inter16x8 => (0, 2 * i, 4, 2),
				Kind::Inter8x16 => (2 * i, 0, 2, 4),
				_ => (0, 0, 4, 4),
			};
			for l in 0..2 {
				for i in 0..parts {
					if mb.pred[i] & (1 << l) == 0 {
						continue;
					}
					let (x, y, w, h) = geometry(i);
					let r = self.ref_idx_cabac(e, around, &cur, l, x, y, active[l])?;
					mb.ref_idx[l][i] = r;
					for by in (y..y + h).step_by(2) {
						for bx in (x..x + w).step_by(2) {
							cur[l][part8(bx, by)] = r as i8;
						}
					}
				}
			}
			for l in 0..2 {
				for i in 0..parts {
					if mb.pred[i] & (1 << l) != 0 {
						mb.mvd[l][i][0] = self.mvd_cabac(e, around, l, geometry(i))?;
					}
				}
			}
		}
		for (l, cur) in cur.iter().enumerate() {
			for (b8, &r) in cur.iter().enumerate() {
				if r > 0 {
					self.ref_ctx[l] |= 1 << b8;
				}
			}
		}
		Ok(())
	}

	/// `ref_idx_lX` of the partition whose top-left 4x4 block is (`x`, `y`), given the current
	/// macroblock's indices so far (9.3.3.1.1.6). A list of one entry codes none.
	#[expect(clippy::too_many_arguments, reason = "a partition's list, position, and context")]
	fn ref_idx_cabac(
		&self,
		e: &mut Engine,
		around: &Around,
		cur: &[[i8; 4]; 2],
		l: usize,
		x: usize,
		y: usize,
		active: u8,
	) -> Result<u8, Error> {
		if active <= 1 {
			return Ok(0);
		}
		let cond = |nx: isize, ny: isize| -> usize {
			if nx >= 0 && ny >= 0 {
				return usize::from(cur[l][part8(nx as usize, ny as usize)] > 0);
			}
			let (n, bx, by) = if nx < 0 {
				(around.a, 3, ny as usize)
			} else {
				(around.b, nx as usize, 3)
			};
			n.map_or(0, |n| {
				usize::from((self.mbs.neighbours[n].ref_ctx[l] >> part8(bx, by)) & 1)
			})
		};
		let (x, y) = (x as isize, y as isize);
		e.ref_idx(cond(x - 1, y) + 2 * cond(x, y - 1), active)
	}

	/// `mvd_lX` of the (sub-)partition of `(x, y, w, h)` 4x4 blocks (9.3.3.1.1.7), recording its
	/// magnitude in `mvd_ctx` for the partitions after it.
	fn mvd_cabac(
		&mut self,
		e: &mut Engine,
		around: &Around,
		l: usize,
		partition @ (x, y, _, _): (usize, usize, usize, usize),
	) -> Result<[i32; 2], Error> {
		let grid = &mut self.mvd_ctx[l];
		let stored = |n: Option<usize>, at: usize| n.map_or([0; 2], |n| self.mbs.neighbours[n].mvd[l][at % 16]);
		let at = x + 4 * y;
		let a = if x > 0 {
			grid[(at - 1) % 16]
		} else {
			stored(around.a, at + 3)
		};
		let b = if y > 0 {
			grid[(at - 4) % 16]
		} else {
			stored(around.b, at + 12)
		};
		let inc = |comp: usize| {
			let sum = u32::from(a[comp]) + u32::from(b[comp]);
			usize::from(sum > 2) + usize::from(sum > 32)
		};
		let mvd = [e.mvd(40, inc(0))?, e.mvd(47, inc(1))?];
		fill(grid, partition, mvd.map(|v| v.unsigned_abs().min(255) as u8));
		Ok(mvd)
	}

	/// `residual()` with CABAC (7.3.5.3), each block's `coded_block_flag` context from its
	/// neighbours (9.3.3.1.1.9).
	fn residual_cabac(&self, e: &mut Engine, around: &Around, mb: &mut Mb) -> Result<(), Error> {
		let mbs = &*self.mbs;
		// An unavailable neighbour counts as coded for an intra macroblock and not for an inter one.
		let missing = if mb.kind.intra() { u16::MAX } else { 0 };
		let dc = |bit: u8| {
			let coded = |n: Option<usize>| n.map_or(missing, |n| mbs.neighbours[n].dc_coded.into());
			usize::from((coded(around.a) >> bit) & 1) + 2 * usize::from((coded(around.b) >> bit) & 1)
		};
		let i16x16 = matches!(mb.kind, Kind::I16x16(_));
		if i16x16 {
			mb.dc = [0; 16];
			if e.coded(Cat::LumaDc, dc(0)) {
				mb.dc_coded |= 1;
				e.residual(Cat::LumaDc, &mut mb.dc)?;
			}
		}
		if mb.transform_8x8 {
			for blk in 0..4 {
				if mb.cbp & (1 << blk) == 0 {
					continue;
				}
				let levels = mb.luma.as_chunks_mut::<4>().0[blk].as_flattened_mut();
				levels.fill(0);
				e.residual8x8(levels.first_chunk_mut().expect("64 levels"))?;
				// In 4:2:0 a coded 8x8 block has an inferred coded_block_flag of 1.
				// Each adjoining 4x4 block reads that flag as its neighbour's context.
				for i in 0..4 {
					mb.total[raster(4 * blk + i)] = 1;
				}
			}
		} else if mb.cbp & 15 != 0 {
			let cat = if i16x16 { Cat::LumaAc } else { Cat::Luma };
			let coded = |n: Option<usize>| n.map_or(missing, |n| mbs.coded[n]);
			let mut flags = Flags::<4>::new(coded(around.a), coded(around.b));
			for (blk, levels) in mb.luma.iter_mut().enumerate() {
				if mb.cbp & (1 << (blk / 4)) == 0 {
					continue;
				}
				let at = RASTER[blk];
				if e.coded(cat, flags.context(at)) {
					flags.set(at);
					*levels = [0; 16];
					mb.total[at] = e.residual(cat, levels)?;
				}
			}
		}

		let chroma = mb.cbp >> 4;
		if chroma == 0 {
			return Ok(());
		}
		for c in 0..2 {
			let bit = 1 + c as u8;
			let mut block = [0; 16];
			if e.coded(Cat::ChromaDc, dc(bit)) {
				mb.dc_coded |= 1 << bit;
				e.residual(Cat::ChromaDc, &mut block)?;
			}
			mb.chroma_dc[c] = [block[0], block[1], block[2], block[3]];
		}
		if chroma != 2 {
			return Ok(());
		}
		for c in 0..2 {
			let coded = |n: Option<usize>| n.map_or(missing, |n| u16::from(mbs.neighbours[n].chroma) >> (4 * c));
			let mut flags = Flags::<2>::new(coded(around.a), coded(around.b));
			for (blk, levels) in mb.chroma_ac[c].iter_mut().enumerate() {
				if e.coded(Cat::ChromaAc, flags.context(blk)) {
					flags.set(blk);
					*levels = [0; 16];
					mb.total[16 + 4 * c + blk] = e.residual(Cat::ChromaAc, levels)?;
				}
			}
		}
		Ok(())
	}
}

/// The `coded_block_flag`s of a plane's blocks, `N` a side, and of the ones left of and above them: a
/// bit each, in rows of `N + 1` that start left of the plane, from the row above it on.
struct Flags<const N: usize>(u32);

impl<const N: usize> Flags<N> {
	/// Given the flags of the macroblocks left and above, by raster bit.
	fn new(left: u16, top: u16) -> Self {
		let mut flags = (u32::from(top) >> (N * (N - 1)) & ((1 << N) - 1)) << 1;
		for y in 0..N {
			flags |= (u32::from(left) >> (N * y + N - 1) & 1) << ((N + 1) * (y + 1));
		}
		Self(flags)
	}

	/// The bit of the block at raster index `at`.
	fn bit(at: usize) -> usize {
		at + at / N + N + 2
	}

	/// `ctxIdxInc` of the flag of the block at raster index `at` (9.3.3.1.1.9).
	fn context(&self, at: usize) -> usize {
		let bit = Self::bit(at);
		(self.0 >> (bit - 1) & 1) as usize + 2 * (self.0 >> (bit - N - 1) & 1) as usize
	}

	fn set(&mut self, at: usize) {
		self.0 |= 1 << Self::bit(at);
	}
}
