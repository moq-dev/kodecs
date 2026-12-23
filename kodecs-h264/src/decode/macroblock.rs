//! The CAVLC macroblock layer (7.3.5): `mb_type`, its prediction syntax, and its residual,
//! parsed into a [`Mb`] for reconstruction.

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::cavlc::{Block, residual_block};
use super::tables::{CBP_INTER, CBP_INTRA, ZIGZAG_8X8};
use crate::syntax::{BitReader, Error};

/// How a macroblock is predicted (Tables 7-11, 7-13, and 7-14).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
	/// `I_NxN`: four 8x8 or sixteen 4x4 blocks, each with its own mode.
	INxN,
	/// `I_16x16_<mode>_<cbp>`: one mode for the whole luma block.
	I16x16(u8),
	/// `I_PCM`: raw samples.
	Pcm,
	/// One 16x16 partition: `P_L0_16x16` or `B_<pred>_16x16`.
	Inter16x16,
	/// Two 16x8 partitions.
	Inter16x8,
	/// Two 8x16 partitions.
	Inter8x16,
	/// Four 8x8 blocks, each with its own `sub_mb_type`: `P_8x8`, `B_8x8`, or `P_8x8ref0`
	/// when every reference index is 0.
	Inter8x8 {
		/// `P_8x8ref0`.
		ref0: bool,
	},
	/// `B_Direct_16x16`.
	Direct,
	/// `P_Skip` or `B_Skip`.
	Skip,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Kind {
	/// Whether the macroblock is intra predicted.
	pub fn intra(self) -> bool {
		matches!(self, Kind::INxN | Kind::I16x16(_) | Kind::Pcm)
	}
}

/// Which reference lists a partition predicts from: bit 0 for list 0, bit 1 for list 1, so 3
/// is bi-prediction; 0 marks a `B_Direct_8x8` block, whose motion direct prediction derives.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const L0: u8 = 1;
/// List 1; see [`L0`].
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const L1: u8 = 2;

/// The least `mvd_lX` component in quarter samples: -8192 luma samples (7.4.5.1), a range of its
/// own beside the vector's, which Annex A bounds.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MVD_MIN: i32 = -32768;
/// The greatest `mvd_lX` component in quarter samples, 8191.75 luma samples; see [`MVD_MIN`].
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const MVD_MAX: i32 = 32767;

/// The partitions and prediction lists of B slice `mb_type` 1 to 21 (Table 7-14).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires 1 <= mb_type <= 21,))]
pub fn b_mb_type(mb_type: u32) -> (Kind, [u8; 2]) {
	if mb_type <= 3 {
		return (Kind::Inter16x16, [mb_type as u8, 0]);
	}
	let t = mb_type - 4;
	let kind = if t & 1 == 0 { Kind::Inter16x8 } else { Kind::Inter8x16 };
	let pred = match t / 2 {
		0 => [L0, L0],
		1 => [L1, L1],
		2 => [L0, L1],
		3 => [L1, L0],
		4 => [L0, 3],
		5 => [L1, 3],
		6 => [3, L0],
		7 => [3, L1],
		_ => [3, 3],
	};
	(kind, pred)
}

/// The prediction lists and shape (0 for 8x8, 1 for 8x4, 2 for 4x8, 3 for 4x4) of B slice
/// `sub_mb_type` 0 to 12 (Table 7-18); `B_Direct_8x8` predicts from no list.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => requires sub <= 12, ensures r.1 <= 3,))]
pub fn b_sub_mb_type(sub: u8) -> (u8, u8) {
	match sub {
		0 => (0, 0),
		1 => (L0, 0),
		2 => (L1, 0),
		3 => (3, 0),
		4 => (L0, 1),
		5 => (L0, 2),
		6 => (L1, 1),
		7 => (L1, 2),
		8 => (3, 1),
		9 => (3, 2),
		10 => (L0, 3),
		11 => (L1, 3),
		_ => (3, 3),
	}
}

/// A parsed macroblock.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone)]
pub struct Mb {
	/// `mb_type`.
	pub kind: Kind,
	/// The prediction lists ([`L0`], [`L1`], or both) of each partition, or of each 8x8 block
	/// of [`Kind::Inter8x8`], where 0 marks `B_Direct_8x8`.
	pub pred: [u8; 4],
	/// The shape of each 8x8 block of [`Kind::Inter8x8`]: 0 for 8x8, 1 for 8x4, 2 for 4x8, 3
	/// for 4x4.
	pub sub: [u8; 4],
	/// `rem_intra{4x4,8x8}_pred_mode` by block index, or -1 to use the predicted mode.
	pub rem_modes: [i8; 16],
	/// `transform_size_8x8_flag`.
	pub transform_8x8: bool,
	/// `intra_chroma_pred_mode`.
	pub chroma_mode: u8,
	/// `ref_idx_l0` and `ref_idx_l1` by partition, or by 8x8 block.
	pub ref_idx: [[u8; 4]; 2],
	/// `mvd_l0` and `mvd_l1` by partition (or 8x8 block) and sub-partition.
	pub mvd: [[[[i32; 2]; 4]; 4]; 2],
	/// `coded_block_pattern`: luma 8x8 blocks in bits 0 to 3, chroma in bits 4 and 5.
	pub cbp: u8,
	/// `mb_qp_delta`.
	pub qp_delta: i32,
	/// `Intra16x16DCLevel`, in scan order.
	pub dc: [i32; 16],
	/// Each luma 4x4 block by `luma4x4BlkIdx`, in scan order; an AC-only block of Intra 16x16
	/// starts at scan position 1. For an 8x8 transform, each four are an 8x8 block, in raster order.
	pub luma: [[i32; 16]; 16],
	/// `ChromaDCLevel` of Cb and Cr.
	pub chroma_dc: [[i32; 4]; 2],
	/// `ChromaACLevel` of Cb and Cr by `chroma4x4BlkIdx`, from scan position 1.
	pub chroma_ac: [[[i32; 16]; 4]; 2],
	/// The non-zero coefficients of each 4x4 block (CAVLC's `TotalCoeff`), for its neighbours'
	/// contexts and the deblocking filter: luma in raster order, then Cb's four and Cr's four.
	pub total: [u8; 24],
	/// The `coded_block_flag`s of the luma DC, Cb DC, and Cr DC blocks in bits 0 to 2, for
	/// CABAC's neighbouring contexts.
	pub dc_coded: u8,
	/// `pcm_sample_luma` and `pcm_sample_chroma`.
	pub pcm: [u8; 384],
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Mb {
	/// An empty skipped macroblock.
	pub const fn new() -> Self {
		Self {
			kind: Kind::Skip,
			pred: [L0; 4],
			sub: [0; 4],
			rem_modes: [-1; 16],
			transform_8x8: false,
			chroma_mode: 0,
			ref_idx: [[0; 4]; 2],
			mvd: [[[[0; 2]; 4]; 4]; 2],
			cbp: 0,
			qp_delta: 0,
			dc: [0; 16],
			luma: [[0; 16]; 16],
			chroma_dc: [[0; 4]; 2],
			chroma_ac: [[[0; 16]; 4]; 2],
			total: [0; 24],
			dc_coded: 0,
			pcm: [0; 384],
		}
	}

	/// Restores inferred syntax before parsing into a reused macroblock.
	///
	/// Both parsers overwrite the payload selected by the kind, prediction lists and
	/// coded block pattern. Uncoded blocks can retain old coefficients, so reconstruction
	/// must check the counts before reading 4x4 levels, even when DC is present.
	pub fn reset(&mut self) {
		self.pred = [L0; 4];
		self.transform_8x8 = false;
		self.ref_idx = [[0; 4]; 2];
		self.qp_delta = 0;
		self.total = [0; 24];
		self.dc_coded = 0;
	}

	/// Whether an inter macroblock signals `transform_size_8x8_flag` after its CBP (7.3.5).
	pub fn inter_transform_8x8(&self, enabled: bool, direct_8x8: bool) -> bool {
		if !enabled || self.cbp & 15 == 0 {
			return false;
		}
		match self.kind {
			Kind::Direct => direct_8x8,
			Kind::Inter8x8 { .. } => {
				let mut i = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(invariant i <= 4, decreases 4 - i,))]
				while i < 4 {
					if self.sub[i] != 0 || (self.pred[i] == 0 && !direct_8x8) {
						return false;
					}
					i += 1;
				}
				true
			}
			Kind::Inter16x16 | Kind::Inter16x8 | Kind::Inter8x16 => true,
			_ => false,
		}
	}
}

/// What parsing a macroblock needs from its slice and neighbours.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy)]
pub struct Context {
	/// A P or B slice, rather than an I slice.
	pub p: bool,
	/// A B slice.
	pub b: bool,
	/// `transform_8x8_mode_flag` in the PPS.
	pub transform_8x8: bool,
	/// `direct_8x8_inference_flag` in the SPS.
	pub direct_8x8: bool,
	/// Whether the SPS uses High profile's longer CAVLC level prefixes.
	pub extended_levels: bool,
	/// `num_ref_idx_l0_active_minus1 + 1` and `num_ref_idx_l1_active_minus1 + 1`.
	pub refs: [u8; 2],
	/// `TotalCoeff` of the blocks left of the macroblock, or -1 where unavailable: luma rows 0
	/// to 3, then Cb rows 0 and 1, then Cr's.
	pub left: [i8; 8],
	/// The same for the blocks above it, by column.
	pub top: [i8; 8],
}

/// The raster index (`x + 4 * y` in 4x4 blocks) of `luma4x4BlkIdx` (6.4.3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(at => requires blk < 16, ensures at < 16,))]
pub fn raster(blk: usize) -> usize {
	let (q, s) = (blk / 4, blk % 4);
	let x = 2 * (q % 2) + s % 2;
	let y = 2 * (q / 2) + s / 2;
	x + 4 * y
}

/// `nC` from the two neighbours' counts, -1 where unavailable (9.2.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
fn predict(a: i8, b: i8) -> i32 {
	if a >= 0 && b >= 0 {
		(a as i32 + b as i32 + 1) / 2
	} else if a >= 0 {
		a as i32
	} else if b >= 0 {
		b as i32
	} else {
		0
	}
}

/// `nC` of the luma block at raster index `at`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires at < 16,))]
pub fn luma_nc(ctx: &Context, total: &[u8; 24], at: usize) -> i32 {
	let (x, y) = (at % 4, at / 4);
	let a = if x > 0 { total[at - 1] as i8 } else { ctx.left[y] };
	let b = if y > 0 { total[at - 4] as i8 } else { ctx.top[x] };
	predict(a, b)
}

/// `nC` of chroma block `blk` (raster in its 2x2) of component `c` (0 for Cb).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires c < 2, blk < 4,))]
pub fn chroma_nc(ctx: &Context, total: &[u8; 24], c: usize, blk: usize) -> i32 {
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

/// `coded_block_pattern` of `me(v)` code `code` (Table 9-4), a table opaque to the proofs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires code < 48,))]
fn cbp(intra: bool, code: u32) -> u8 {
	if intra {
		CBP_INTRA[code as usize]
	} else {
		CBP_INTER[code as usize]
	}
}

/// The raster index of `position` in an 8x8 block's scan, a table opaque to the proofs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(requires position < 64,))]
fn raster8x8(position: usize) -> usize {
	ZIGZAG_8X8[position].into()
}

/// `ref_idx_lX`, `te(v)` with range `refs - 1` (9.1.2), absent with one reference.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
fn ref_idx(r: &mut BitReader, refs: u8) -> Result<u8, Error> {
	match refs {
		0 | 1 => Ok(0),
		2 => Ok(if r.flag()? { 0 } else { 1 }),
		_ => Ok(r.read_ue_max(refs as u32 - 1)? as u8),
	}
}

/// One `mvd_lX` pair, each component within [`MVD_MIN`, `MVD_MAX`]; the slice checks the vector
/// it adds up to against its level's range.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
fn mvd(r: &mut BitReader) -> Result<[i32; 2], Error> {
	let x = r.read_se_bounded(MVD_MIN, MVD_MAX)?;
	let y = r.read_se_bounded(MVD_MIN, MVD_MAX)?;
	Ok([x, y])
}

/// The partitions of an inter `mb_type`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(n => ensures 1 <= n <= 4,))]
pub fn partitions(kind: Kind) -> usize {
	match kind {
		Kind::Inter16x16 => 1,
		Kind::Inter16x8 | Kind::Inter8x16 => 2,
		_ => 4,
	}
}

/// The sub-partitions of a sub-macroblock shape.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(n => ensures 1 <= n <= 4,))]
pub fn sub_partitions(sub: u8) -> usize {
	match sub {
		0 => 1,
		1 | 2 => 2,
		_ => 4,
	}
}

/// Parses `macroblock_layer()` into `mb`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
pub fn parse(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	mb.reset();
	let mut mb_type = r.read_ue_max(if ctx.b {
		48
	} else if ctx.p {
		30
	} else {
		25
	})?;
	if ctx.b {
		if mb_type < 23 {
			if mb_type == 0 {
				mb.kind = Kind::Direct;
				mb.pred = [0; 4];
			} else if mb_type == 22 {
				mb.kind = Kind::Inter8x8 { ref0: false };
			} else {
				let (kind, pred) = b_mb_type(mb_type);
				mb.kind = kind;
				mb.pred = [pred[0], pred[1], 0, 0];
			}
			return inter(r, ctx, mb);
		}
		mb_type -= 23;
	} else if ctx.p {
		if mb_type < 5 {
			mb.kind = match mb_type {
				0 => Kind::Inter16x16,
				1 => Kind::Inter16x8,
				2 => Kind::Inter8x16,
				3 => Kind::Inter8x8 { ref0: false },
				_ => Kind::Inter8x8 { ref0: true },
			};
			return inter(r, ctx, mb);
		}
		mb_type -= 5;
	}
	if mb_type == 0 {
		mb.kind = Kind::INxN;
		mb.transform_8x8 = ctx.transform_8x8 && r.flag()?;
		let blocks = if mb.transform_8x8 { 4 } else { 16 };
		let mut blk = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), blk <= blocks <= 16, decreases blocks - blk,))]
		while blk < blocks {
			mb.rem_modes[blk] = if r.flag()? { -1 } else { r.read_bits(3)? as i8 };
			blk += 1;
		}
		mb.chroma_mode = r.read_ue_max(3)? as u8;
		let code = r.read_ue_max(47)?;
		mb.cbp = cbp(true, code);
	} else if mb_type == 25 {
		mb.kind = Kind::Pcm;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), decreases r.remaining(),))]
		while !r.byte_aligned() {
			// pcm_alignment_zero_bit
			if r.read_bit()? {
				return Err(Error::Range);
			}
		}
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), i <= 384, decreases 384 - i,))]
		while i < 384 {
			mb.pcm[i] = r.read_bits(8)? as u8;
			i += 1;
		}
		mb.total = [16; 24];
		return Ok(());
	} else {
		let t = (mb_type - 1) as u8;
		mb.kind = Kind::I16x16(t % 4);
		mb.cbp = ((t / 4) % 3) * 16 + if t >= 12 { 15 } else { 0 };
		mb.chroma_mode = r.read_ue_max(3)? as u8;
	}
	residual(r, ctx, mb)
}

/// The prediction syntax of an inter macroblock (7.3.5.1 and 7.3.5.2), then its residual.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
fn inter(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	if let Kind::Inter8x8 { ref0 } = mb.kind {
		let mut i = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), i <= 4, decreases 4 - i,))]
		while i < 4 {
			if ctx.b {
				let (pred, shape) = b_sub_mb_type(r.read_ue_max(12)? as u8);
				mb.pred[i] = pred;
				mb.sub[i] = shape;
			} else {
				mb.sub[i] = r.read_ue_max(3)? as u8;
			}
			i += 1;
		}
		let mut l = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l <= 2, decreases 2 - l,))]
		while l < 2 {
			let mut i = 0;
			#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l < 2, i <= 4, decreases 4 - i,))]
			while i < 4 {
				if !ref0 && mb.pred[i] & (1u8 << l as u8) != 0 {
					mb.ref_idx[l][i] = ref_idx(r, ctx.refs[l])?;
				}
				i += 1;
			}
			l += 1;
		}
		let mut l = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l <= 2, decreases 2 - l,))]
		while l < 2 {
			let mut i = 0;
			#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l < 2, i <= 4, decreases 4 - i,))]
			while i < 4 {
				if mb.pred[i] & (1u8 << l as u8) != 0 {
					let parts = sub_partitions(mb.sub[i]);
					let mut s = 0;
					#[cfg_attr(verus_keep_ghost, verus_spec(
						invariant
							r.wf(),
							l < 2,
							i < 4,
							s <= parts <= 4,
						decreases parts - s,
					))]
					while s < parts {
						mb.mvd[l][i][s] = mvd(r)?;
						s += 1;
					}
				}
				i += 1;
			}
			l += 1;
		}
	} else if mb.kind != Kind::Direct {
		let parts = partitions(mb.kind);
		let mut l = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l <= 2, parts <= 4, decreases 2 - l,))]
		while l < 2 {
			let mut i = 0;
			#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l < 2, i <= parts <= 4, decreases parts - i,))]
			while i < parts {
				if mb.pred[i] & (1u8 << l as u8) != 0 {
					mb.ref_idx[l][i] = ref_idx(r, ctx.refs[l])?;
				}
				i += 1;
			}
			l += 1;
		}
		let mut l = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l <= 2, parts <= 4, decreases 2 - l,))]
		while l < 2 {
			let mut i = 0;
			#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), l < 2, i <= parts <= 4, decreases parts - i,))]
			while i < parts {
				if mb.pred[i] & (1u8 << l as u8) != 0 {
					mb.mvd[l][i][0] = mvd(r)?;
				}
				i += 1;
			}
			l += 1;
		}
	}
	let code = r.read_ue_max(47)?;
	mb.cbp = cbp(false, code);
	mb.transform_8x8 = mb.inter_transform_8x8(ctx.transform_8x8, ctx.direct_8x8) && r.flag()?;
	residual(r, ctx, mb)
}

/// `mb_qp_delta` and `residual()` (7.3.5 and 7.3.5.3) with CAVLC and 4:2:0 chroma.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
))]
fn residual(r: &mut BitReader, ctx: &Context, mb: &mut Mb) -> Result<(), Error> {
	let i16x16 = matches!(mb.kind, Kind::I16x16(_));
	if mb.cbp == 0 && !i16x16 {
		return Ok(());
	}
	// In -(26 + QpBdOffsetY / 2)..=(25 + QpBdOffsetY / 2) (7.4.5).
	mb.qp_delta = r.read_se_bounded(-26, 25)?;

	// Each block parses into `block`, as Verus takes no reference into an array.
	let mut block = [0i32; 16];
	if i16x16 {
		let nc = luma_nc(ctx, &mb.total, 0);
		residual_block(r, nc, Block::Full, ctx.extended_levels, &mut block)?;
		mb.dc = block;
	}
	let kind = if i16x16 { Block::Ac } else { Block::Full };
	let mut blk = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), blk <= 16, decreases 16 - blk,))]
	while blk < 16 {
		if mb.cbp & (1u8 << (blk / 4) as u8) != 0 {
			let at = raster(blk);
			let nc = luma_nc(ctx, &mb.total, at);
			block = [0; 16];
			let total = residual_block(r, nc, kind, ctx.extended_levels, &mut block)?;
			mb.total[at] = total;
			if mb.transform_8x8 {
				// The 8x8 block's four lists interleave in its scan (7.3.5.3.1).
				let mut i = 0;
				#[cfg_attr(verus_keep_ghost, verus_spec(invariant blk < 16, i <= 16, decreases 16 - i,))]
				while i < 16 {
					let position = raster8x8(4 * i + blk % 4) % 64;
					mb.luma[4 * (blk / 4) + position / 16][position % 16] = block[i];
					i += 1;
				}
			} else if total != 0 {
				mb.luma[blk] = block;
			}
		}
		blk += 1;
	}

	let chroma = mb.cbp >> 4;
	if chroma == 0 {
		return Ok(());
	}
	let mut c = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), c <= 2, decreases 2 - c,))]
	while c < 2 {
		block = [0; 16];
		residual_block(r, -1, Block::ChromaDc, ctx.extended_levels, &mut block)?;
		mb.chroma_dc[c] = [block[0], block[1], block[2], block[3]];
		c += 1;
	}
	if chroma & 2 == 0 {
		return Ok(());
	}
	let mut c = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), c <= 2, decreases 2 - c,))]
	while c < 2 {
		let mut blk = 0;
		#[cfg_attr(verus_keep_ghost, verus_spec(invariant r.wf(), c < 2, blk <= 4, decreases 4 - blk,))]
		while blk < 4 {
			let nc = chroma_nc(ctx, &mb.total, c, blk);
			block = [0; 16];
			let total = residual_block(r, nc, Block::Ac, ctx.extended_levels, &mut block)?;
			if total != 0 {
				mb.total[16 + 4 * c + blk] = total;
				mb.chroma_ac[c][blk] = block;
			}
			blk += 1;
		}
		c += 1;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	/// `x` then `y` as `se(v)` (9.1.1), zero-padded to bytes.
	fn se_pair(x: i32, y: i32) -> Vec<u8> {
		let mut bits = Vec::new();
		for v in [x, y] {
			let code = if v > 0 {
				2 * v.unsigned_abs() - 1
			} else {
				2 * v.unsigned_abs()
			} + 1;
			let len = 32 - code.leading_zeros();
			bits.extend((1..len).map(|_| false));
			bits.extend((0..len).rev().map(|i| (code >> i) & 1 == 1));
		}
		let mut bytes = vec![0u8; bits.len().div_ceil(8)];
		for (n, &bit) in bits.iter().enumerate() {
			bytes[n / 8] |= u8::from(bit) << (7 - n % 8);
		}
		bytes
	}

	/// An `mvd_lX` component reads within [-8192, 8191.75] luma samples and fails just past it
	/// (7.4.5.1), on either axis.
	#[test]
	fn mvd_range() {
		let read = |x, y| mvd(&mut BitReader::new(&se_pair(x, y)).unwrap());
		assert_eq!(read(MVD_MIN, MVD_MAX), Ok([MVD_MIN, MVD_MAX]));
		assert_eq!(read(MVD_MAX, MVD_MIN), Ok([MVD_MAX, MVD_MIN]));
		assert_eq!(read(MVD_MIN - 1, 0), Err(Error::Range));
		assert_eq!(read(MVD_MAX + 1, 0), Err(Error::Range));
		assert_eq!(read(0, MVD_MIN - 1), Err(Error::Range));
		assert_eq!(read(0, MVD_MAX + 1), Err(Error::Range));
	}
}
