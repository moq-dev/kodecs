//! CAVLC residual blocks (7.3.5.3.2, 9.2).

use super::tables::{COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC};
use crate::syntax::{BitReader, Error};

/// The coefficient count a block holds at most: 16 for a 4x4 block, 15 for its AC alone, and 4
/// for a 4:2:0 chroma DC block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
	/// A whole 4x4 block, or Intra 16x16's luma DC.
	Full,
	/// The 15 AC coefficients of an Intra 16x16 luma or a chroma 4x4 block.
	Ac,
	/// The 2x2 chroma DC of 4:2:0.
	ChromaDc,
}

impl Block {
	/// `maxNumCoeff`.
	fn max(self) -> usize {
		match self {
			Block::Full => 16,
			Block::Ac => 15,
			Block::ChromaDc => 4,
		}
	}
}

/// Reads the code of `table` the next bits hold, returning its index: each entry is a (code,
/// length) pair, and length 0 marks an entry with no code.
fn vlc(r: &mut BitReader, table: &[(u8, u8)]) -> Result<usize, Error> {
	let bits = r.peek_bits(16);
	let mut i = 0;
	while i < table.len() {
		let (code, len) = table[i];
		if len > 0 && bits >> (16 - u32::from(len)) == u32::from(code) {
			r.skip_bits(usize::from(len))?;
			return Ok(i);
		}
		i += 1;
	}
	Err(Error::Range)
}

/// Reads `residual_block_cavlc()` of `kind` with neighbour prediction `nc` (9.2.1), writing its
/// coefficients in scan order to the start of `coeff`, which the caller zeroed, and returning
/// `TotalCoeff`.
pub fn residual_block(r: &mut BitReader, nc: i32, kind: Block, coeff: &mut [i32; 16]) -> Result<u8, Error> {
	let class = match nc {
		-1 => 4,
		0 | 1 => 0,
		2 | 3 => 1,
		4..=7 => 2,
		_ => 3,
	};
	let token = vlc(r, &COEFF_TOKEN[class])?;
	let total = token / 4;
	let ones = token % 4;
	let max = kind.max();
	if total > max {
		return Err(Error::Range);
	}
	if total == 0 {
		return Ok(0);
	}

	// Levels, highest frequency first (9.2.2).
	let mut level = [0i32; 16];
	let mut suffix_length: u32 = if total > 10 && ones < 3 { 1 } else { 0 };
	let mut i = 0;
	while i < total {
		if i < ones {
			level[i] = if r.flag()? { -1 } else { 1 };
			i += 1;
			continue;
		}
		let mut prefix: u32 = 0;
		while !r.read_bit()? {
			prefix += 1;
			// Baseline, Main, and 8-bit High keep level_prefix within 15 (9.2.2.1).
			if prefix > 15 {
				return Err(Error::Range);
			}
		}
		let mut code = (prefix.min(15) << suffix_length) as i32;
		if suffix_length > 0 || prefix >= 14 {
			let size = if prefix == 14 && suffix_length == 0 {
				4
			} else if prefix >= 15 {
				prefix - 3
			} else {
				suffix_length
			};
			code += r.read_bits(size)? as i32;
		}
		if prefix >= 15 && suffix_length == 0 {
			code += 15;
		}
		if i == ones && ones < 3 {
			code += 2;
		}
		level[i] = if code % 2 == 0 {
			(code + 2) >> 1
		} else {
			(-code - 1) >> 1
		};
		if suffix_length == 0 {
			suffix_length = 1;
		}
		if level[i].abs() > (3 << (suffix_length - 1)) && suffix_length < 6 {
			suffix_length += 1;
		}
		i += 1;
	}

	// Zeros between them (9.2.3).
	let mut zeros_left = 0usize;
	if total < max {
		zeros_left = if kind == Block::ChromaDc {
			vlc(r, &TOTAL_ZEROS_DC[total])?
		} else {
			vlc(r, &TOTAL_ZEROS[total])?
		};
		if total + zeros_left > max {
			return Err(Error::Range);
		}
	}
	let mut run = [0usize; 16];
	let mut i = 0;
	while i + 1 < total {
		if zeros_left > 0 {
			let before = vlc(r, &RUN_BEFORE[zeros_left.min(7)])?;
			if before > zeros_left {
				return Err(Error::Range);
			}
			run[i] = before;
			zeros_left -= before;
		}
		i += 1;
	}
	run[total - 1] = zeros_left;

	let mut at = 0;
	let mut i = total;
	while i > 0 {
		i -= 1;
		at += run[i];
		coeff[at] = level[i];
		at += 1;
	}
	Ok(total as u8)
}
