//! The CABAC arithmetic decoding engine (9.3.1.2, 9.3.3.2), its context variables (9.3.1.1),
//! and the binarizations that need no neighbouring macroblocks (9.3.2).

use std::hint::select_unpredictable;

use super::macroblock::{MVD_MAX, MVD_MIN};
use super::tables::{CABAC_INIT, CABAC_INIT_8X8, LAST_8X8, RANGE_LPS, SIGNIFICANT_8X8, TRANS_LPS, TRANS_MPS};
use crate::syntax::Error;

/// The state index of ctxIdx 399. The terminating bin (276) has no state, and 277 to 398
/// belong to field-coded pictures, so ctxIdx 399 to 435 follow 0 to 275 directly.
const TRANSFORM_8X8: usize = CABAC_INIT.len();
const CONTEXTS: usize = TRANSFORM_8X8 + CABAC_INIT_8X8.len();

/// Each context state `pStateIdx << 1 | valMPS` after an MPS, then after an LPS (9.3.3.2.1.1).
const TRANSITIONS: [[u8; 2]; 128] = transitions();

const fn transitions() -> [[u8; 2]; 128] {
	let mut out = [[0u8; 2]; 128];
	let mut s = 0;
	while s < 128 {
		let (state, mps) = (s >> 1, s & 1);
		out[s][0] = (TRANS_MPS[state] << 1) | mps as u8;
		// An LPS in state 0 swaps which symbol is most probable.
		let flip = if state == 0 { 1 } else { 0 };
		out[s][1] = (TRANS_LPS[state] << 1) | (mps ^ flip) as u8;
		s += 1;
	}
	out
}

/// `ctxBlockCat` (Table 9-32): which kind of residual block a coefficient belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
	/// Intra 16x16 luma DC.
	LumaDc = 0,
	/// Intra 16x16 luma AC.
	LumaAc = 1,
	/// A luma 4x4 block of any other macroblock.
	Luma = 2,
	/// 4:2:0 chroma DC.
	ChromaDc = 3,
	/// Chroma AC.
	ChromaAc = 4,
}

impl Cat {
	/// `maxNumCoeff`.
	fn max(self) -> usize {
		match self {
			Cat::LumaDc | Cat::Luma => 16,
			Cat::LumaAc | Cat::ChromaAc => 15,
			Cat::ChromaDc => 4,
		}
	}
}

/// `ctxIdxBlockCatOffset` of `coded_block_flag`, the significance maps, and
/// `coeff_abs_level_minus1` (Table 9-30), by `ctxBlockCat`.
const CBF_OFFSET: [usize; 5] = [0, 4, 8, 12, 16];
const MAP_OFFSET: [usize; 5] = [0, 15, 29, 44, 47];
const LEVEL_OFFSET: [usize; 5] = [0, 10, 20, 30, 39];

/// The largest coefficient magnitude an 8-bit stream may code: levels lie within
/// `-2^(7 + BitDepth)..2^(7 + BitDepth)` (7.4.5.3.3).
const MAX_LEVEL: u32 = 1 << 15;

/// The arithmetic decoder over one slice's data, with its context variables.
pub struct Engine<'a> {
	/// The slice's RBSP, or as much of it as has arrived.
	data: &'a [u8],
	s: State,
}

/// What an [`Engine`] keeps between pieces of its slice's data: everything but the data.
#[derive(Clone)]
pub struct State {
	/// The next byte of the data to load; past its end, zeros load.
	pos: usize,
	/// `codIOffset` in the bits above the low `bits`, which hold the stream's next bits.
	value: u64,
	/// How many stream bits `value` holds beyond `codIOffset`.
	bits: u32,
	/// `codIRange`.
	range: u32,
	/// Each context's `pStateIdx << 1 | valMPS`.
	ctx: [u8; CONTEXTS],
}

impl<'a> Engine<'a> {
	/// Initialises the contexts for a slice (9.3.1.1), column 0 of [`CABAC_INIT`] for I slices
	/// and `1 + cabac_init_idc` otherwise, at `SliceQPY` `qp`, and the engine at byte `at` of
	/// `data`, the first after `cabac_alignment_one_bit`. The PPS enables the 8x8 contexts.
	pub fn new(data: &'a [u8], at: usize, column: usize, qp: i32, transform_8x8: bool) -> Result<Self, Error> {
		let qp = qp.clamp(0, 51);
		let mut ctx = [0u8; CONTEXTS];
		let high = if transform_8x8 { &CABAC_INIT_8X8[..] } else { &[] };
		for (state, init) in ctx.iter_mut().zip(CABAC_INIT.iter().chain(high)) {
			let (m, n) = init[column];
			let pre = (((i32::from(m) * qp) >> 4) + i32::from(n)).clamp(1, 126);
			*state = if pre <= 63 {
				((63 - pre) << 1) as u8
			} else {
				(((pre - 64) << 1) | 1) as u8
			};
		}
		let mut engine = Self {
			data,
			s: State {
				pos: at,
				value: 0,
				bits: 0,
				range: 510,
				ctx,
			},
		};
		engine.start(at)?;
		Ok(engine)
	}

	/// Resumes an engine over `data`, which holds at least the bits `state` consumed.
	///
	/// The stream bits `state` had loaded past its data's end were zeros, so they load again
	/// from `data`: what it decodes from here on depends only on the bits it consumes.
	pub fn resume(data: &'a [u8], state: State) -> Self {
		let mut engine = Self { data, s: state };
		let at = engine.consumed();
		let offset = engine.s.value >> engine.s.bits;
		engine.s.pos = at / 8;
		let skip = (at % 8) as u32;
		let byte = u64::from(engine.byte()) & (0xff >> skip);
		engine.s.value = (offset << (8 - skip)) | byte;
		engine.s.bits = 8 - skip;
		engine.refill();
		engine
	}

	/// What to [`resume`](Self::resume) from.
	pub fn save(&self) -> State {
		self.s.clone()
	}

	/// (Re)starts the engine at byte `at` (9.3.1.2): `codIRange` 510 and `codIOffset` the next
	/// 9 bits, which may not be 510 or 511.
	fn start(&mut self, at: usize) -> Result<(), Error> {
		self.s.pos = at;
		self.s.value = 0;
		self.s.range = 510;
		// Eight bytes hold the 9 bits of codIOffset and 55 more.
		for _ in 0..8 {
			self.s.value = (self.s.value << 8) | u64::from(self.byte());
		}
		self.s.bits = 55;
		if self.s.value >> self.s.bits >= 510 {
			return Err(Error::Range);
		}
		Ok(())
	}

	/// The next byte, or zero past the data.
	fn byte(&mut self) -> u8 {
		let byte = self.data.get(self.s.pos).copied().unwrap_or(0);
		self.s.pos += 1;
		byte
	}

	/// Tops up the stream bits below `codIOffset`, keeping all 64 bits in use.
	#[inline]
	fn refill(&mut self) {
		while self.s.bits <= 47 {
			self.s.value = (self.s.value << 8) | u64::from(self.byte());
			self.s.bits += 8;
		}
	}

	/// The stream bits consumed, counting `codIOffset`'s.
	pub fn consumed(&self) -> usize {
		self.s.pos * 8 - self.s.bits as usize
	}

	/// Fails once the engine has read past the slice's data, which it fills with zeros, so a
	/// truncated slice stops at the macroblock that ran out instead of at its end.
	pub fn check_eof(&self) -> Result<(), Error> {
		if self.consumed() > self.data.len() * 8 {
			return Err(Error::Eof);
		}
		Ok(())
	}

	/// `DecodeDecision` (9.3.3.2.1) with context `i`.
	#[inline]
	pub fn decision(&mut self, i: usize) -> bool {
		// A renormalisation shifts in at most 6 bits, after an LPS of range 6.
		if self.s.bits < 8 {
			self.refill();
		}
		let s = self.s.ctx[i] as usize;
		let lps = u32::from(RANGE_LPS[s >> 1][((self.s.range >> 6) & 3) as usize]);
		let mps = self.s.range - lps;
		let scaled = u64::from(mps) << self.s.bits;
		// Whether a bin is the LPS is the data itself, which a branch predictor can't learn.
		let is_lps = self.s.value >= scaled;
		self.s.value = select_unpredictable(is_lps, self.s.value.wrapping_sub(scaled), self.s.value);
		let range = select_unpredictable(is_lps, lps, mps);
		self.s.ctx[i] = TRANSITIONS[s][usize::from(is_lps)];
		let shift = range.leading_zeros() - 23;
		self.s.range = range << shift;
		self.s.bits -= shift;
		(s & 1 != 0) ^ is_lps
	}

	/// `DecodeBypass` (9.3.3.2.3).
	#[inline]
	pub fn bypass(&mut self) -> bool {
		if self.s.bits < 8 {
			self.refill();
		}
		self.s.bits -= 1;
		let scaled = u64::from(self.s.range) << self.s.bits;
		let one = self.s.value >= scaled;
		self.s.value = select_unpredictable(one, self.s.value.wrapping_sub(scaled), self.s.value);
		one
	}

	/// `DecodeTerminate` (9.3.3.2.4): after a 1, the last bit `codIOffset` took is the last the
	/// engine reads.
	pub fn terminate(&mut self) -> bool {
		if self.s.bits < 8 {
			self.refill();
		}
		self.s.range -= 2;
		let scaled = u64::from(self.s.range) << self.s.bits;
		if self.s.value >= scaled {
			return true;
		}
		if self.s.range < 256 {
			self.s.range <<= 1;
			self.s.bits -= 1;
		}
		false
	}

	/// Reads an `I_PCM` macroblock's samples after its `mb_type` terminated the engine: the
	/// `pcm_alignment_zero_bit`s, the 384 samples, then the engine restarts after them
	/// (9.3.1.2).
	pub fn pcm(&mut self, samples: &mut [u8; 384]) -> Result<(), Error> {
		let at = self.consumed();
		let start = at.div_ceil(8);
		if !at.is_multiple_of(8) {
			let byte = self.data.get(at / 8).copied().ok_or(Error::Eof)?;
			if byte & (0xff >> (at % 8)) != 0 {
				return Err(Error::Range);
			}
		}
		let bytes = self.data.get(start..start + 384).ok_or(Error::Eof)?;
		samples.copy_from_slice(bytes);
		self.start(start + 384)
	}

	/// Checks that `end_of_slice_flag`'s terminating bin read the RBSP's stop bit, or a bit
	/// before it in the same byte, so the slice data is neither cut short nor followed by more.
	///
	/// 9.3.3.2.4 makes the last bit the engine reads the stop bit, but x264 flushes its
	/// arithmetic coder to a byte boundary, ending on the stop bit up to 7 bits later, which
	/// FFmpeg and other decoders read past.
	pub fn finish(&self) -> Result<(), Error> {
		let last = self.data.iter().rposition(|&b| b != 0).ok_or(Error::NoStopBit)?;
		let stop = last * 8 + 7 - self.data[last].trailing_zeros() as usize;
		// codIOffset alone takes 9 bits.
		let consumed = self.consumed();
		if consumed > stop + 1 || stop / 8 != (consumed - 1) / 8 {
			return Err(Error::Range);
		}
		Ok(())
	}

	/// A unary or truncated unary value from bins at contexts `first`, then `rest` from the
	/// second bin on: at most `max` ones (the TU code of `max` has no closing zero), and an
	/// error past `limit` ones for an unbounded code.
	fn unary(&mut self, first: usize, rest: impl Fn(u32) -> usize, max: u32) -> u32 {
		if !self.decision(first) {
			return 0;
		}
		let mut n = 1;
		while n < max && self.decision(rest(n)) {
			n += 1;
		}
		n
	}

	/// `mb_type` of an I slice (Table 9-26), or its suffix in a P or B slice, with `offset` 3,
	/// 17, or 32 and, in an I slice, the first bin's increment `inc`. Returns 0 for `I_NxN`,
	/// 1 to 24 for Intra 16x16, and 25 for `I_PCM`.
	pub fn mb_type_i(&mut self, offset: usize, inc: usize) -> u32 {
		let i_slice = offset == 3;
		if !self.decision(offset + if i_slice { inc } else { 0 }) {
			return 0;
		}
		if self.terminate() {
			return 25;
		}
		// The contexts of the luma bin, the two chroma bins, and the two prediction mode bins,
		// which keep their contexts whether or not the second chroma bin is present (Tables 9-29
		// and 9-31).
		let (luma, chroma, chroma2, pred0, pred1) = if i_slice { (3, 4, 5, 6, 7) } else { (1, 2, 2, 3, 3) };
		let luma = u32::from(self.decision(offset + luma));
		let mut chroma_cbp = 0;
		if self.decision(offset + chroma) {
			chroma_cbp = 1 + u32::from(self.decision(offset + chroma2));
		}
		let high = u32::from(self.decision(offset + pred0));
		let low = u32::from(self.decision(offset + pred1));
		1 + (2 * high + low) + 4 * chroma_cbp + 12 * luma
	}

	/// The prefix of `mb_type` in a P slice (Table 9-27): `Some` of 0 to 3 for an inter type,
	/// `None` for an intra one, whose suffix follows.
	pub fn mb_type_p(&mut self) -> Option<u32> {
		if self.decision(14) {
			return None;
		}
		Some(if self.decision(15) {
			if self.decision(17) { 1 } else { 2 }
		} else if self.decision(16) {
			3
		} else {
			0
		})
	}

	/// The prefix of `mb_type` in a B slice (Table 9-27) with first-bin increment `inc`:
	/// `Some` of 0 to 22 for an inter type, `None` for an intra one, whose suffix follows.
	pub fn mb_type_b(&mut self, inc: usize) -> Option<u32> {
		if !self.decision(27 + inc) {
			return Some(0);
		}
		if !self.decision(30) {
			return Some(1 + u32::from(self.decision(32)));
		}
		let b2 = self.decision(31);
		let b3 = u32::from(self.decision(32));
		let b4 = u32::from(self.decision(32));
		let b5 = u32::from(self.decision(32));
		if !b2 {
			return Some(3 + (b3 << 2 | b4 << 1 | b5));
		}
		if b3 == 0 {
			let b6 = u32::from(self.decision(32));
			return Some(12 + (b4 << 2 | b5 << 1 | b6));
		}
		match (b4, b5) {
			(1, 1) => Some(22),
			(1, 0) => Some(11),
			(0, 1) => None,
			_ => Some(20 + u32::from(self.decision(32))),
		}
	}

	/// `sub_mb_type` in a P slice (Table 9-28).
	pub fn sub_mb_type_p(&mut self) -> u8 {
		if self.decision(21) {
			0
		} else if !self.decision(22) {
			1
		} else if self.decision(23) {
			2
		} else {
			3
		}
	}

	/// `sub_mb_type` in a B slice (Table 9-28).
	pub fn sub_mb_type_b(&mut self) -> u8 {
		if !self.decision(36) {
			return 0;
		}
		if !self.decision(37) {
			return 1 + u8::from(self.decision(39));
		}
		if !self.decision(38) {
			let b3 = u8::from(self.decision(39));
			let b4 = u8::from(self.decision(39));
			return 3 + (b3 << 1 | b4);
		}
		if !self.decision(39) {
			let b4 = u8::from(self.decision(39));
			let b5 = u8::from(self.decision(39));
			return 7 + (b4 << 1 | b5);
		}
		11 + u8::from(self.decision(39))
	}

	/// `ref_idx_lX` (U binarization) with first-bin increment `inc`, which must stay below
	/// `active`.
	pub fn ref_idx(&mut self, inc: usize, active: u8) -> Result<u8, Error> {
		let max = u32::from(active.max(1));
		// One more one than the list allows marks the value out of range.
		let v = self.unary(54 + inc, |n| if n == 1 { 58 } else { 59 }, max);
		if v >= max {
			return Err(Error::Range);
		}
		Ok(v as u8)
	}

	/// One `mvd_lX` component (UEG3, signed, uCoff 9), `offset` 40 for horizontal and 47 for
	/// vertical, with first-bin increment `inc`.
	pub fn mvd(&mut self, offset: usize, inc: usize) -> Result<i32, Error> {
		let prefix = self.unary(offset + inc, |n| offset + [3, 3, 4, 5, 6, 6, 6, 6, 6][n as usize], 9);
		if prefix == 0 {
			return Ok(0);
		}
		let mut abs = prefix;
		if prefix == 9 {
			abs += self.exp_golomb(3)?;
		}
		let v = if self.bypass() { -(abs as i32) } else { abs as i32 };
		if !(MVD_MIN..=MVD_MAX).contains(&v) {
			return Err(Error::Range);
		}
		Ok(v)
	}

	/// The k-th order Exp-Golomb suffix of a UEGk code, in bypass bins, refusing one past 2^16.
	fn exp_golomb(&mut self, mut k: u32) -> Result<u32, Error> {
		let mut value = 0u32;
		while self.bypass() {
			value += 1 << k;
			k += 1;
			if k > 16 {
				return Err(Error::Range);
			}
		}
		while k > 0 {
			k -= 1;
			value += u32::from(self.bypass()) << k;
		}
		Ok(value)
	}

	/// `mb_qp_delta` with first-bin increment `inc`: the U binarization of Table 9-3's mapping,
	/// within -26..=25 (7.4.5).
	pub fn qp_delta(&mut self, inc: usize) -> Result<i32, Error> {
		let mapped = self.unary(60 + inc, |n| if n == 1 { 62 } else { 63 }, 53);
		// 51 maps to +26 and 52 to -26.
		if mapped > 52 || mapped == 51 {
			return Err(Error::Range);
		}
		let k = mapped as i32;
		Ok(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
	}

	/// The Intra 4x4 or 8x8 prediction mode syntax, returning -1 for the predicted mode.
	pub fn intra_nxn_mode(&mut self) -> i8 {
		if self.decision(68) {
			return -1;
		}
		let mut rem = 0;
		for bit in 0..3 {
			rem |= i8::from(self.decision(69)) << bit;
		}
		rem
	}

	/// `intra_chroma_pred_mode` (TU, cMax 3) with first-bin increment `inc`.
	pub fn chroma_mode(&mut self, inc: usize) -> u8 {
		self.unary(64 + inc, |_| 67, 3) as u8
	}

	/// The luma half of `coded_block_pattern`: bin `b8`'s increment comes from `inc`, given the
	/// bins decoded so far.
	pub fn cbp_luma(&mut self, inc: impl Fn(usize, u8) -> usize) -> u8 {
		let mut cbp = 0u8;
		for b8 in 0..4 {
			cbp |= u8::from(self.decision(73 + inc(b8, cbp))) << b8;
		}
		cbp
	}

	/// The chroma half of `coded_block_pattern` (TU, cMax 2), with each bin's increment from the
	/// neighbours, `inc[bin]`.
	pub fn cbp_chroma(&mut self, inc: [usize; 2]) -> u8 {
		if !self.decision(77 + inc[0]) {
			return 0;
		}
		1 + u8::from(self.decision(77 + 4 + inc[1]))
	}

	/// `mb_skip_flag` with increment `inc`, `offset` 11 in P slices and 24 in B slices.
	pub fn skip(&mut self, offset: usize, inc: usize) -> bool {
		self.decision(offset + inc)
	}

	/// `transform_size_8x8_flag`, with increment `inc` from the two neighbours.
	pub fn transform_8x8(&mut self, inc: usize) -> bool {
		self.decision(TRANSFORM_8X8 + inc)
	}

	/// `residual_block_cabac()` (7.3.5.3.3) of `cat` with `coded_block_flag` increment `inc`,
	/// writing the coefficients in scan order to the start of `coeff`, which the caller zeroed,
	/// and returning how many are non-zero.
	pub fn residual(&mut self, cat: Cat, inc: usize, coeff: &mut [i32; 16]) -> Result<u8, Error> {
		let c = cat as usize;
		if !self.decision(85 + CBF_OFFSET[c] + inc) {
			return Ok(0);
		}
		let max = cat.max();
		let (sig, last) = (105 + MAP_OFFSET[c], 166 + MAP_OFFSET[c]);
		let positions = self.significance(max, |i| (sig + i, last + i));
		self.levels(positions, 227 + LEVEL_OFFSET[c], cat == Cat::ChromaDc, coeff)
	}

	/// Luma 8x8 residual, whose `coded_block_flag` is inferred to be 1 in 4:2:0 (7.3.5.3.3).
	pub fn residual8x8(&mut self, coeff: &mut [i32; 64]) -> Result<(), Error> {
		let positions = self.significance(64, |i| {
			(TRANSFORM_8X8 + 3 + SIGNIFICANT_8X8[i], TRANSFORM_8X8 + 18 + LAST_8X8[i])
		});
		self.levels(positions, TRANSFORM_8X8 + 27, false, coeff)?;
		Ok(())
	}

	/// Bits marking the significant scan positions (9.3.3.1.3).
	fn significance(&mut self, size: usize, contexts: impl Fn(usize) -> (usize, usize)) -> u64 {
		let mut positions = 0;
		for i in 0..size - 1 {
			let (sig, last) = contexts(i);
			if self.decision(sig) {
				positions |= 1 << i;
				if self.decision(last) {
					return positions;
				}
			}
		}
		positions | (1 << (size - 1))
	}

	/// Reads the levels in reverse scan order (9.3.3.1.3).
	fn levels(&mut self, mut positions: u64, base: usize, chroma_dc: bool, coeff: &mut [i32]) -> Result<u8, Error> {
		let (mut eq1, mut gt1) = (0usize, 0usize);
		while positions != 0 {
			let pos = 63 - positions.leading_zeros() as usize;
			positions ^= 1 << pos;
			let first = base + if gt1 != 0 { 0 } else { (1 + eq1).min(4) };
			let mut abs = 1u32;
			if self.decision(first) {
				// Chroma DC's contexts stop one short, before chroma AC's (9.3.3.1.3).
				let ctx = base + 5 + gt1.min(4 - usize::from(chroma_dc));
				let mut prefix = 1;
				while prefix < 14 && self.decision(ctx) {
					prefix += 1;
				}
				abs += prefix;
				if prefix == 14 {
					abs += self.exp_golomb(0)?;
				}
				if abs > MAX_LEVEL {
					return Err(Error::Range);
				}
				gt1 += 1;
			} else {
				eq1 += 1;
			}
			let negative = self.bypass();
			if !negative && abs == MAX_LEVEL {
				return Err(Error::Range);
			}
			coeff[pos] = if negative { -(abs as i32) } else { abs as i32 };
		}
		Ok((eq1 + gt1) as u8)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A stream of 0xff bytes is no valid start, as codIOffset would be 511.
	#[test]
	fn start_refuses_full_offset() {
		assert!(Engine::new(&[0xff; 4], 0, 0, 26, false).is_err());
		assert!(Engine::new(&[0x00; 4], 0, 0, 26, false).is_ok());
	}

	/// The engine fails once it has read a bit past the data, though it reads on in zeros.
	#[test]
	fn check_eof() {
		// codIOffset takes 9 of the 16 bits.
		let mut engine = Engine::new(&[0; 2], 0, 0, 26, false).unwrap();
		for _ in 0..7 {
			assert_eq!(engine.check_eof(), Ok(()));
			engine.bypass();
		}
		assert_eq!(engine.check_eof(), Ok(()));
		engine.bypass();
		assert_eq!(engine.check_eof(), Err(Error::Eof));
	}
}
