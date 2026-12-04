//! The CAVLC macroblock layer (7.3.5): `mb_type`, its prediction syntax, and its residual,
//! parsed into a [`Mb`] for reconstruction.

use super::cavlc::{Block, residual_block};
use super::tables::{CBP_INTER, CBP_INTRA};
use crate::syntax::{BitReader, Error};

/// How a macroblock is predicted (Tables 7-11, 7-13, and 7-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	/// `I_NxN`: sixteen 4x4 blocks, each with its own mode.
	I4x4,
	/// `I_16x16_<mode>_<cbp>`: one mode for the whole luma block.
	I16x16(u8),
	/// `I_PCM`: raw samples.
	Pcm,
	/// `P_L0_16x16`.
	P16x16,
	/// `P_L0_L0_16x8`.
	P16x8,
	/// `P_L0_L0_8x16`.
	P8x16,
	/// `P_8x8`, or `P_8x8ref0` when every reference index is 0.
	P8x8 {
		/// `P_8x8ref0`.
		ref0: bool,
	},
	/// `P_Skip`.
	PSkip,
}

impl Kind {
	/// Whether the macroblock is intra predicted.
	pub fn intra(self) -> bool {
		matches!(self, Kind::I4x4 | Kind::I16x16(_) | Kind::Pcm)
	}
}

/// A parsed macroblock.
#[derive(Debug, Clone)]
pub struct Mb {
	/// `mb_type`.
	pub kind: Kind,
	/// `sub_mb_type` of each 8x8 block of `P_8x8`: 0 for 8x8, 1 for 8x4, 2 for 4x8, 3 for 4x4.
	pub sub: [u8; 4],
	/// `rem_intra4x4_pred_mode` by `luma4x4BlkIdx`, or -1 where
	/// `prev_intra4x4_pred_mode_flag` takes the predicted mode.
	pub rem_modes: [i8; 16],
	/// `intra_chroma_pred_mode`.
	pub chroma_mode: u8,
	/// `ref_idx_l0` by partition, or by 8x8 block in `P_8x8`.
	pub ref_idx: [u8; 4],
	/// `mvd_l0` by partition (or 8x8 block) and sub-partition.
	pub mvd: [[[i32; 2]; 4]; 4],
	/// `coded_block_pattern`: luma 8x8 blocks in bits 0 to 3, chroma in bits 4 and 5.
	pub cbp: u8,
	/// `mb_qp_delta`.
	pub qp_delta: i32,
	/// `Intra16x16DCLevel`, in scan order.
	pub dc: [i32; 16],
	/// Each luma 4x4 block by `luma4x4BlkIdx`, in scan order; an AC-only block of Intra 16x16
	/// starts at scan position 1.
	pub luma: [[i32; 16]; 16],
	/// `ChromaDCLevel` of Cb and Cr.
	pub chroma_dc: [[i32; 4]; 2],
	/// `ChromaACLevel` of Cb and Cr by `chroma4x4BlkIdx`, from scan position 1.
	pub chroma_ac: [[[i32; 16]; 4]; 2],
	/// `TotalCoeff` of each 4x4 block, for its neighbours' `nC`: luma in raster order, then
	/// Cb's four and Cr's four.
	pub total: [u8; 24],
	/// `pcm_sample_luma` and `pcm_sample_chroma`.
	pub pcm: [u8; 384],
}

impl Mb {
	/// An empty `P_Skip` macroblock.
	pub fn new() -> Self {
		Self {
			kind: Kind::PSkip,
			sub: [0; 4],
			rem_modes: [-1; 16],
			chroma_mode: 0,
			ref_idx: [0; 4],
			mvd: [[[0; 2]; 4]; 4],
			cbp: 0,
			qp_delta: 0,
			dc: [0; 16],
			luma: [[0; 16]; 16],
			chroma_dc: [[0; 4]; 2],
			chroma_ac: [[[0; 16]; 4]; 2],
			total: [0; 24],
			pcm: [0; 384],
		}
	}
}

/// What parsing a macroblock needs from its slice and neighbours.
#[derive(Debug, Clone, Copy)]
pub struct Context {
	/// A P slice, rather than an I slice.
	pub p: bool,
	/// `num_ref_idx_l0_active_minus1 + 1`.
	pub refs: u8,
	/// `TotalCoeff` of the blocks left of the macroblock, or -1 where unavailable: luma rows 0
	/// to 3, then Cb rows 0 and 1, then Cr's.
	pub left: [i8; 8],
	/// The same for the blocks above it, by column.
	pub top: [i8; 8],
}

/// The raster index (`x + 4 * y` in 4x4 blocks) of `luma4x4BlkIdx` (6.4.3).
pub fn raster(blk: usize) -> usize {
	let (q, s) = (blk / 4, blk % 4);
	let x = 2 * (q % 2) + s % 2;
	let y = 2 * (q / 2) + s / 2;
	x + 4 * y
}

/// `nC` from the two neighbours' counts, -1 where unavailable (9.2.1).
fn predict(a: i8, b: i8) -> i32 {
	match (a >= 0, b >= 0) {
		(true, true) => (i32::from(a) + i32::from(b) + 1) >> 1,
		(true, false) => a.into(),
		(false, true) => b.into(),
		(false, false) => 0,
	}
}

/// `nC` of the luma block at raster index `at`.
fn luma_nc(ctx: &Context, total: &[u8; 24], at: usize) -> i32 {
	let (x, y) = (at % 4, at / 4);
	let a = if x > 0 { total[at - 1] as i8 } else { ctx.left[y] };
	let b = if y > 0 { total[at - 4] as i8 } else { ctx.top[x] };
	predict(a, b)
}

/// `nC` of chroma block `blk` (raster in its 2x2) of component `c` (0 for Cb).
fn chroma_nc(ctx: &Context, total: &[u8; 24], c: usize, blk: usize) -> i32 {
	let (x, y) = (blk % 2, blk / 2);
	let base = 16 + 4 * c;
	let a = if x > 0 {
		total[base + blk - 1] as i8
	} else {
		ctx.left[4 + 2 * c + y]
	};
	let b = if y > 0 {
		total[base + blk - 2] as i8
	} else {
		ctx.top[4 + 2 * c + x]
	};
	predict(a, b)
}

/// `ref_idx_l0`, `te(v)` with range `refs - 1` (9.1.2), absent with one reference.
fn ref_idx(r: &mut BitReader, refs: u8) -> Result<u8, Error> {
	match refs {
		0 | 1 => Ok(0),
		2 => Ok(u8::from(!r.flag()?)),
		_ => Ok(r.read_ue_max(u32::from(refs) - 1)? as u8),
	}
}

/// One `mvd_l0` pair. Each component of a motion vector lies within [-8192, 8191] quarter
/// samples (Table A-1), so a difference of two lies within twice that.
fn mvd(r: &mut BitReader) -> Result<[i32; 2], Error> {
	Ok([r.read_se_bounded(-16384, 16383)?, r.read_se_bounded(-16384, 16383)?])
}

/// The partitions of an inter `mb_type`, and the sub-partitions of a `sub_mb_type`.
pub fn partitions(kind: Kind) -> usize {
	match kind {
		Kind::P16x16 => 1,
		Kind::P16x8 | Kind::P8x16 => 2,
		_ => 4,
	}
}

/// The sub-partitions of a `sub_mb_type`.
pub fn sub_partitions(sub: u8) -> usize {
	match sub {
		0 => 1,
		1 | 2 => 2,
		_ => 4,
	}
}

/// Parses `macroblock_layer()` into `mb`.
pub fn parse(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	*mb = Mb::new();
	let mut mb_type = r.read_ue_max(if ctx.p { 30 } else { 25 })?;
	if ctx.p {
		if mb_type < 5 {
			mb.kind = match mb_type {
				0 => Kind::P16x16,
				1 => Kind::P16x8,
				2 => Kind::P8x16,
				3 => Kind::P8x8 { ref0: false },
				_ => Kind::P8x8 { ref0: true },
			};
			return inter(r, ctx, mb);
		}
		mb_type -= 5;
	}
	match mb_type {
		0 => {
			mb.kind = Kind::I4x4;
			for blk in 0..16 {
				mb.rem_modes[blk] = if r.flag()? { -1 } else { r.read_bits(3)? as i8 };
			}
			mb.chroma_mode = r.read_ue_max(3)? as u8;
			let code = r.read_ue_max(47)?;
			mb.cbp = CBP_INTRA[code as usize];
		}
		25 => {
			mb.kind = Kind::Pcm;
			while !r.byte_aligned() {
				// pcm_alignment_zero_bit
				if r.flag()? {
					return Err(Error::Range);
				}
			}
			for sample in mb.pcm.iter_mut() {
				*sample = r.read_bits(8)? as u8;
			}
			mb.total = [16; 24];
			return Ok(());
		}
		_ => {
			let t = (mb_type - 1) as u8;
			mb.kind = Kind::I16x16(t % 4);
			mb.cbp = ((t / 4) % 3) << 4 | if t >= 12 { 15 } else { 0 };
			mb.chroma_mode = r.read_ue_max(3)? as u8;
		}
	}
	residual(r, ctx, mb)
}

/// The prediction syntax of an inter macroblock (7.3.5.1 and 7.3.5.2), then its residual.
fn inter(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	if let Kind::P8x8 { ref0 } = mb.kind {
		for sub in mb.sub.iter_mut() {
			*sub = r.read_ue_max(3)? as u8;
		}
		if !ref0 {
			for i in 0..4 {
				mb.ref_idx[i] = ref_idx(r, ctx.refs)?;
			}
		}
		for i in 0..4 {
			for s in 0..sub_partitions(mb.sub[i]) {
				mb.mvd[i][s] = mvd(r)?;
			}
		}
	} else {
		let parts = partitions(mb.kind);
		for i in 0..parts {
			mb.ref_idx[i] = ref_idx(r, ctx.refs)?;
		}
		for i in 0..parts {
			mb.mvd[i][0] = mvd(r)?;
		}
	}
	let code = r.read_ue_max(47)?;
	mb.cbp = CBP_INTER[code as usize];
	residual(r, ctx, mb)
}

/// `mb_qp_delta` and `residual()` (7.3.5 and 7.3.5.3) with CAVLC and 4:2:0 chroma.
fn residual(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	let i16x16 = matches!(mb.kind, Kind::I16x16(_));
	if mb.cbp == 0 && !i16x16 {
		return Ok(());
	}
	// In -(26 + QpBdOffsetY / 2)..=(25 + QpBdOffsetY / 2) (7.4.5).
	mb.qp_delta = r.read_se_bounded(-26, 25)?;

	if i16x16 {
		let nc = luma_nc(ctx, &mb.total, 0);
		residual_block(r, nc, Block::Full, &mut mb.dc)?;
	}
	for blk in 0..16 {
		if mb.cbp & (1 << (blk / 4)) == 0 {
			continue;
		}
		let at = raster(blk);
		let nc = luma_nc(ctx, &mb.total, at);
		let kind = if i16x16 { Block::Ac } else { Block::Full };
		mb.total[at] = residual_block(r, nc, kind, &mut mb.luma[blk])?;
	}

	let chroma = mb.cbp >> 4;
	if chroma == 0 {
		return Ok(());
	}
	for c in 0..2 {
		let mut dc = [0; 16];
		residual_block(r, -1, Block::ChromaDc, &mut dc)?;
		mb.chroma_dc[c].copy_from_slice(&dc[..4]);
	}
	if chroma & 2 == 0 {
		return Ok(());
	}
	for c in 0..2 {
		for blk in 0..4 {
			let nc = chroma_nc(ctx, &mb.total, c, blk);
			mb.total[16 + 4 * c + blk] = residual_block(r, nc, Block::Ac, &mut mb.chroma_ac[c][blk])?;
		}
	}
	Ok(())
}
