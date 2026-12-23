//! CAVLC residual blocks (7.3.5.3.2, 9.2).

#[cfg(verus_keep_ghost)]
use vstd::arithmetic::power2::{lemma_pow2_strictly_increases, lemma2_to64, pow2};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::tables::{COEFF_TOKEN, RUN_BEFORE, TOTAL_ZEROS, TOTAL_ZEROS_DC};
use crate::syntax::{BitReader, Error};

/// The coefficient count a block holds at most: 16 for a 4x4 block, 15 for its AC alone, and 4
/// for a 4:2:0 chroma DC block.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
	/// A whole 4x4 block, or Intra 16x16's luma DC.
	Full,
	/// The 15 AC coefficients of an Intra 16x16 luma or a chroma 4x4 block.
	Ac,
	/// The 2x2 chroma DC of 4:2:0.
	ChromaDc,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Block {
	/// `maxNumCoeff`.
	#[cfg_attr(verus_keep_ghost, verus_spec(n => ensures 4 <= n <= 16, self is ChromaDc ==> n == 4,))]
	pub fn max(self) -> usize {
		match self {
			Block::Full => 16,
			Block::Ac => 15,
			Block::ChromaDc => 4,
		}
	}
}

#[cfg(test)]
mod test;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
struct Table {
	codes: &'static [(u8, u8)],
	first: [u8; 256],
}

/// Start at the first code compatible with the next byte. Short codes own every
/// suffix of their prefix. Longer codes can share a byte, so fill backwards.
const fn indexed<const ROWS: usize, const N: usize>(rows: &'static [[(u8, u8); N]; ROWS]) -> [Table; ROWS] {
	assert!(N <= u8::MAX as usize);
	let mut tables = [Table {
		codes: &[],
		first: [N as u8; 256],
	}; ROWS];
	let mut row = 0;
	while row < ROWS {
		tables[row].codes = &rows[row];
		let mut i = N;
		while i > 0 {
			i -= 1;
			let (code, len) = rows[row][i];
			if len == 0 {
				continue;
			}
			let start = (code as usize) << (16 - len);
			let end = start + (1 << (16 - len));
			let mut byte = start >> 8;
			while byte <= (end - 1) >> 8 {
				tables[row].first[byte] = i as u8;
				byte += 1;
			}
		}
		row += 1;
	}
	tables
}

// The tables, opaque to the proofs beyond their sizes.

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(t => requires class < 5, ensures t.codes.len() == 68,))]
fn coeff_token(class: usize) -> &'static Table {
	static TABLES: [Table; 5] = indexed(&COEFF_TOKEN);
	&TABLES[class]
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(t => requires 1 <= total < 16, ensures t.codes.len() == 16,))]
fn total_zeros(total: usize) -> &'static Table {
	static TABLES: [Table; 16] = indexed(&TOTAL_ZEROS);
	&TABLES[total]
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(t => requires 1 <= total < 4, ensures t.codes.len() == 4,))]
fn total_zeros_dc(total: usize) -> &'static Table {
	static TABLES: [Table; 4] = indexed(&TOTAL_ZEROS_DC);
	&TABLES[total]
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
#[cfg_attr(verus_keep_ghost, verus_spec(t => requires 1 <= zeros_left < 8, ensures t.codes.len() == 15,))]
fn run_before(zeros_left: usize) -> &'static Table {
	static TABLES: [Table; 8] = indexed(&RUN_BEFORE);
	&TABLES[zeros_left]
}

/// Reads the code of `table` the next bits hold, returning its index: each entry is a (code,
/// length) pair, and length 0 marks an entry with no code.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
		res matches Ok(i) ==> i < table.codes.len(),
))]
#[inline(always)]
fn vlc(r: &mut BitReader, table: &Table) -> Result<usize, Error> {
	let bits = r.peek_bits(16);
	let byte = (bits >> 8) as u8;
	let mut i = table.first[byte as usize] as usize;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
		decreases table.codes.len() - i,
	))]
	while i < table.codes.len() {
		let (code, len) = table.codes[i];
		if 0 < len && len <= 16 && bits >> (16 - len as u32) == code as u32 {
			r.skip_bits(len as usize)?;
			return Ok(i);
		}
		i += 1;
	}
	Err(Error::Range)
}

/// Reads a non-trailing-one coefficient level (9.2.2).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
		suffix_length <= 6,
	ensures
		final(r).wf(),
		res matches Ok(value) ==> -32768 <= value <= 32767,
))]
fn level_value(r: &mut BitReader, suffix_length: u32, first: bool, extended_levels: bool) -> Result<i32, Error> {
	// Annex A caps level_prefix at 15 through Main. 8-bit High can use up to 19 (9.2.2.1).
	let limit = if extended_levels { 19 } else { 15 };
	let mut prefix: u32 = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			prefix <= limit <= 19,
		decreases r.remaining(),
	))]
	while !r.read_bit()? {
		if prefix == limit {
			return Err(Error::Range);
		}
		prefix += 1;
	}
	let head = if prefix < 15 { prefix } else { 15 };
	proof! {
		assert(head << suffix_length <= 960) by (bit_vector)
			requires head <= 15, suffix_length <= 6;
	}
	let mut code = (head << suffix_length) as i32;
	let size = if prefix == 14 && suffix_length == 0 {
		4
	} else if prefix >= 15 {
		prefix - 3
	} else {
		suffix_length
	};
	if size != 0 {
		let suffix = r.read_bits(size)?;
		proof! {
			lemma2_to64();
			if size < 16 {
				lemma_pow2_strictly_increases(size as nat, 16);
			}
		}
		code += suffix as i32;
	}
	if prefix >= 15 && suffix_length == 0 {
		code += 15;
	}
	if prefix >= 16 {
		let extra = 1u32 << (prefix - 3);
		proof! {
			assert(8192 <= 1u32 << ((prefix - 3) as u32) <= 65536) by (bit_vector)
				requires 16 <= prefix <= 19;
		}
		code += extra as i32 - 4096;
	}
	if first {
		code += 2;
	}
	let value = if code % 2 == 0 {
		(code + 2) / 2
	} else {
		-((code + 1) / 2)
	};
	match value {
		-32768..=32767 => Ok(value),
		_ => Err(Error::Range),
	}
}

/// Reads `residual_block_cavlc()` of `kind` with neighbour prediction `nc` (9.2.1), writing its
/// coefficients in scan order to the start of `coeff`, which the caller zeroed, and returning
/// `TotalCoeff`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
		res matches Ok(total) ==> total <= 16,
))]
pub fn residual_block(
	r: &mut BitReader,
	nc: i32,
	kind: Block,
	extended_levels: bool,
	coeff: &mut [i32; 16],
) -> Result<u8, Error> {
	let class = match nc {
		-1 => 4,
		0 | 1 => 0,
		2 | 3 => 1,
		4..=7 => 2,
		_ => 3,
	};
	let token = vlc(r, coeff_token(class))?;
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
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			i <= total <= 16,
			ones < 4,
			suffix_length <= 6,
		decreases total - i,
	))]
	while i < total {
		if i < ones {
			level[i] = if r.flag()? { -1 } else { 1 };
			i += 1;
			continue;
		}
		let value = level_value(r, suffix_length, i == ones && ones < 3, extended_levels)?;
		level[i] = value;
		if suffix_length == 0 {
			suffix_length = 1;
		}
		let magnitude = if value < 0 { -value } else { value };
		if magnitude as u32 > 3u32 << (suffix_length - 1) && suffix_length < 6 {
			suffix_length += 1;
		}
		i += 1;
	}

	// Zeros between them (9.2.3), placing each level as its run comes: level 0, the highest
	// frequency, sits at TotalCoeff + total_zeros - 1, and each run of zeros below a level
	// moves the next down past it.
	let mut zeros_left = 0usize;
	if total < max {
		zeros_left = if let Block::ChromaDc = kind {
			vlc(r, total_zeros_dc(total))?
		} else {
			vlc(r, total_zeros(total))?
		};
		if total + zeros_left > max {
			return Err(Error::Range);
		}
	}
	let mut at = total + zeros_left - 1;
	let mut i = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			1 <= total <= 16,
			total + zeros_left <= 16,
			i < total ==> at + i + 1 == total + zeros_left,
		decreases total - i,
	))]
	while i < total {
		coeff[at] = level[i];
		if i + 1 < total {
			let mut before = 0;
			if zeros_left > 0 {
				before = vlc(r, run_before(if zeros_left < 7 { zeros_left } else { 7 }))?;
				if before > zeros_left {
					return Err(Error::Range);
				}
			}
			zeros_left -= before;
			at -= before + 1;
		}
		i += 1;
	}
	Ok(total as u8)
}
