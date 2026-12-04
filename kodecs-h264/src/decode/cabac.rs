//! The CABAC arithmetic decoding engine (9.3.1.2, 9.3.3.2), its context variables (9.3.1.1),
//! and the binarizations that need no neighbouring macroblocks (9.3.2).

use std::hint::select_unpredictable;

use super::macroblock::{MVD_MAX, MVD_MIN};
use super::tables::{CABAC_INIT, RANGE_LPS, TRANS_LPS, TRANS_MPS};
use crate::syntax::Error;

/// The context variables a progressive slice reads: ctxIdx 0 to 275. The field-coded
/// significance maps (277 to 398) belong to interlaced pictures, and ctxIdx 276 is the
/// terminating bin, which has no state.
const CONTEXTS: usize = 276;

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
	/// The slice's RBSP.
	data: &'a [u8],
	/// The next byte of `data` to load; past its end, zeros load.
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
	/// `data`, the first after `cabac_alignment_one_bit`.
	pub fn new(data: &'a [u8], at: usize, column: usize, qp: i32) -> Result<Self, Error> {
		let qp = qp.clamp(0, 51);
		let mut ctx = [0u8; CONTEXTS];
		for (state, init) in ctx.iter_mut().zip(CABAC_INIT.iter()) {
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
			pos: at,
			value: 0,
			bits: 0,
			range: 510,
			ctx,
		};
		engine.start(at)?;
		Ok(engine)
	}

	/// (Re)starts the engine at byte `at` (9.3.1.2): `codIRange` 510 and `codIOffset` the next
	/// 9 bits, which may not be 510 or 511.
	fn start(&mut self, at: usize) -> Result<(), Error> {
		self.pos = at;
		self.value = 0;
		self.range = 510;
		// Eight bytes hold the 9 bits of codIOffset and 55 more.
		for _ in 0..8 {
			self.value = (self.value << 8) | u64::from(self.byte());
		}
		self.bits = 55;
		if self.value >> self.bits >= 510 {
			return Err(Error::Range);
		}
		Ok(())
	}

	/// The next byte, or zero past the data.
	fn byte(&mut self) -> u8 {
		let byte = self.data.get(self.pos).copied().unwrap_or(0);
		self.pos += 1;
		byte
	}

	/// Tops up the stream bits below `codIOffset`, keeping all 64 bits in use.
	#[inline]
	fn refill(&mut self) {
		while self.bits <= 47 {
			self.value = (self.value << 8) | u64::from(self.byte());
			self.bits += 8;
		}
	}

	/// The stream bits consumed, counting `codIOffset`'s.
	fn consumed(&self) -> usize {
		self.pos * 8 - self.bits as usize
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
		if self.bits < 8 {
			self.refill();
		}
		let s = self.ctx[i] as usize;
		let lps = u32::from(RANGE_LPS[s >> 1][((self.range >> 6) & 3) as usize]);
		let mps = self.range - lps;
		let scaled = u64::from(mps) << self.bits;
		// Whether a bin is the LPS is the data itself, which a branch predictor can't learn.
		let is_lps = self.value >= scaled;
		self.value = select_unpredictable(is_lps, self.value.wrapping_sub(scaled), self.value);
		let range = select_unpredictable(is_lps, lps, mps);
		self.ctx[i] = TRANSITIONS[s][usize::from(is_lps)];
		let shift = range.leading_zeros() - 23;
		self.range = range << shift;
		self.bits -= shift;
		(s & 1 != 0) ^ is_lps
	}

	/// `DecodeBypass` (9.3.3.2.3).
	#[inline]
	pub fn bypass(&mut self) -> bool {
		if self.bits < 8 {
			self.refill();
		}
		self.bits -= 1;
		let scaled = u64::from(self.range) << self.bits;
		let one = self.value >= scaled;
		self.value = select_unpredictable(one, self.value.wrapping_sub(scaled), self.value);
		one
	}

	/// `DecodeTerminate` (9.3.3.2.4): after a 1, the last bit `codIOffset` took is the last the
	/// engine reads.
	pub fn terminate(&mut self) -> bool {
		if self.bits < 8 {
			self.refill();
		}
		self.range -= 2;
		let scaled = u64::from(self.range) << self.bits;
		if self.value >= scaled {
			return true;
		}
		if self.range < 256 {
			self.range <<= 1;
			self.bits -= 1;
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

	/// `prev_intra4x4_pred_mode_flag` and `rem_intra4x4_pred_mode`: -1 for the predicted mode,
	/// or the remaining mode.
	pub fn intra4x4_mode(&mut self) -> i8 {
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
		// The significant scan positions, lowest first.
		let mut at = [0u8; 16];
		let mut n = 0;
		let mut ended = false;
		for i in 0..max - 1 {
			if self.decision(sig + i) {
				at[n] = i as u8;
				n += 1;
				if self.decision(last + i) {
					ended = true;
					break;
				}
			}
		}
		if !ended {
			at[n] = (max - 1) as u8;
			n += 1;
		}

		// Levels, highest frequency first (9.3.3.1.3).
		let base = 227 + LEVEL_OFFSET[c];
		let (mut eq1, mut gt1) = (0usize, 0usize);
		for &pos in at[..n].iter().rev() {
			let first = base + if gt1 != 0 { 0 } else { (1 + eq1).min(4) };
			let mut abs = 1u32;
			if self.decision(first) {
				// Chroma DC's contexts stop one short, before chroma AC's (9.3.3.1.3).
				let ctx = base + 5 + gt1.min(4 - usize::from(cat == Cat::ChromaDc));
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
			coeff[pos as usize] = if self.bypass() { -(abs as i32) } else { abs as i32 };
		}
		Ok(n as u8)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The state tables move toward certainty on an MPS and away on an LPS, swapping the MPS
	/// only from state 0, and the LPS range shrinks with the state.
	#[test]
	fn tables_monotonic() {
		for s in 0..64usize {
			assert!(TRANS_MPS[s] as usize >= s.min(62));
			assert!(TRANS_LPS[s] as usize <= s);
			for q in 1..4 {
				assert!(RANGE_LPS[s][q] >= RANGE_LPS[s][q - 1]);
			}
			if s > 0 && s < 63 {
				assert!(RANGE_LPS[s][0] <= RANGE_LPS[s - 1][0]);
			}
		}
		assert_eq!(TRANSITIONS[0][1], 1, "an LPS in state 0 swaps the MPS");
		assert_eq!(TRANSITIONS[1][1], 0);
		assert_eq!(
			TRANSITIONS[2 * 5][1],
			2 * 4,
			"an LPS in state 5 drops to 4 keeping the MPS"
		);
	}

	/// A stream of 0xff bytes is no valid start, as codIOffset would be 511.
	#[test]
	fn start_refuses_full_offset() {
		assert!(Engine::new(&[0xff; 4], 0, 0, 26).is_err());
		assert!(Engine::new(&[0x00; 4], 0, 0, 26).is_ok());
	}

	/// The arithmetic encoder of 9.3.4.2, starting from the contexts the decoder initialises.
	struct Encoder {
		ctx: [u8; CONTEXTS],
		low: u32,
		range: u32,
		outstanding: u32,
		first: bool,
		bits: Vec<bool>,
	}

	impl Encoder {
		fn new(column: usize, qp: i32) -> Self {
			Self {
				ctx: Engine::new(&[0; 9], 0, column, qp).unwrap().ctx,
				low: 0,
				range: 510,
				outstanding: 0,
				first: true,
				bits: Vec::new(),
			}
		}

		/// `PutBit`.
		fn put(&mut self, bit: bool) {
			if !self.first {
				self.bits.push(bit);
			}
			self.first = false;
			for _ in 0..self.outstanding {
				self.bits.push(!bit);
			}
			self.outstanding = 0;
		}

		/// `RenormE`.
		fn renorm(&mut self) {
			while self.range < 256 {
				if self.low < 256 {
					self.put(false);
				} else if self.low >= 512 {
					self.low -= 512;
					self.put(true);
				} else {
					self.low -= 256;
					self.outstanding += 1;
				}
				self.range <<= 1;
				self.low <<= 1;
			}
		}

		/// `EncodeDecision`.
		fn decision(&mut self, i: usize, bin: bool) {
			let s = self.ctx[i] as usize;
			let lps = u32::from(RANGE_LPS[s >> 1][((self.range >> 6) & 3) as usize]);
			self.range -= lps;
			let is_lps = bin != (s & 1 != 0);
			if is_lps {
				self.low += self.range;
				self.range = lps;
			}
			self.ctx[i] = TRANSITIONS[s][usize::from(is_lps)];
			self.renorm();
		}

		/// `EncodeBypass`.
		fn bypass(&mut self, bin: bool) {
			self.low <<= 1;
			if bin {
				self.low += self.range;
			}
			if self.low >= 1024 {
				self.put(true);
				self.low -= 1024;
			} else if self.low < 512 {
				self.put(false);
			} else {
				self.low -= 512;
				self.outstanding += 1;
			}
		}

		/// A terminating 1 and `EncodeFlush`, whose last bit is the stop bit.
		fn flush(mut self) -> Vec<bool> {
			self.range -= 2;
			self.low += self.range;
			self.range = 2;
			self.renorm();
			self.put((self.low >> 9) & 1 == 1);
			self.bits.push((self.low >> 8) & 1 == 1);
			self.bits.push(true);
			self.bits
		}

		/// [`Self::flush`]'s bits as bytes, zero-padded.
		fn finish(self) -> Vec<u8> {
			pack(&self.flush())
		}

		/// One `mvd_lX` component as UEG3 with uCoff 9 (9.3.2.3), contexts as [`Engine::mvd`].
		fn mvd(&mut self, offset: usize, inc: usize, v: i32) {
			let abs = v.unsigned_abs();
			let ctx = |n: u32| {
				offset
					+ if n == 0 {
						inc
					} else {
						[3, 3, 4, 5, 6, 6, 6, 6, 6][n as usize]
					}
			};
			let prefix = abs.min(9);
			for n in 0..prefix {
				self.decision(ctx(n), true);
			}
			if prefix < 9 {
				self.decision(ctx(prefix), false);
			} else {
				let (mut suffix, mut k) = (abs - 9, 3);
				while suffix >= 1 << k {
					self.bypass(true);
					suffix -= 1 << k;
					k += 1;
				}
				self.bypass(false);
				while k > 0 {
					k -= 1;
					self.bypass((suffix >> k) & 1 == 1);
				}
			}
			if abs != 0 {
				self.bypass(v < 0);
			}
		}
	}

	fn pack(bits: &[bool]) -> Vec<u8> {
		let mut bytes = vec![0u8; bits.len().div_ceil(8) + 8];
		for (n, &bit) in bits.iter().enumerate() {
			bytes[n / 8] |= u8::from(bit) << (7 - n % 8);
		}
		bytes
	}

	/// The stop bit may follow the last bit the engine reads within that bit's byte, as x264's
	/// byte-aligned flush puts it, but not in a later byte.
	#[test]
	fn finish_stop_bit() {
		// Lengths across byte alignments.
		for len in 0..12 {
			let mut enc = Encoder::new(1, 26);
			for n in 0..len {
				enc.mvd(40, 0, n * 5 - 7);
			}
			let bits = enc.flush();
			for pad in 0..=9 {
				let mut padded = bits.clone();
				if pad > 0 {
					padded.extend((1..pad).map(|_| false));
					padded.push(true);
				}
				let data = pack(&padded);
				let mut engine = Engine::new(&data, 0, 1, 26).unwrap();
				for n in 0..len {
					assert_eq!(engine.mvd(40, 0), Ok(n * 5 - 7));
				}
				assert!(engine.terminate());
				let last = bits.len() - 1;
				let expected = if (last + pad) / 8 == last / 8 {
					Ok(())
				} else {
					Err(Error::Range)
				};
				assert_eq!(engine.finish(), expected, "{len} values, stop bit {pad} late");
			}
		}
	}

	/// The engine fails once it has read a bit past the data, though it reads on in zeros.
	#[test]
	fn check_eof() {
		// codIOffset takes 9 of the 16 bits.
		let mut engine = Engine::new(&[0; 2], 0, 0, 26).unwrap();
		for _ in 0..7 {
			assert_eq!(engine.check_eof(), Ok(()));
			engine.bypass();
		}
		assert_eq!(engine.check_eof(), Ok(()));
		engine.bypass();
		assert_eq!(engine.check_eof(), Err(Error::Eof));
	}

	/// An `mvd_lX` component reads within [-8192, 8191.75] luma samples and fails just past it
	/// (7.4.5.1), for both components and either sign.
	#[test]
	fn mvd_range() {
		let cases = [
			(MVD_MIN, true),
			(MVD_MAX, true),
			(MVD_MIN - 1, false),
			(MVD_MAX + 1, false),
			(0, true),
			(9, true),
			(-8, true),
		];
		for offset in [40, 47] {
			for (v, ok) in cases {
				let mut enc = Encoder::new(1, 26);
				// A small value first, so the engine reads the edge from adapted contexts.
				enc.mvd(offset, 1, -3);
				enc.mvd(offset, 2, v);
				let data = enc.finish();
				let mut engine = Engine::new(&data, 0, 1, 26).unwrap();
				assert_eq!(engine.mvd(offset, 1), Ok(-3));
				let expected = if ok { Ok(v) } else { Err(Error::Range) };
				assert_eq!(engine.mvd(offset, 2), expected, "mvd {v} at offset {offset}");
			}
		}
	}
}
