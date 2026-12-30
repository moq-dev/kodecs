use super::*;
use crate::decode::tables::{
	CABAC_INIT, CABAC_INIT_8X8, LAST_8X8, RANGE_LPS, SIGNIFICANT_8X8, TRANS_LPS, TRANS_MPS, ZIGZAG_8X8,
};
use crate::syntax::Error;

const CONTEXTS: usize = 313;
const TRANSFORM_8X8: usize = 276;

/// The engine and residual syntax as the spec's flowcharts write them, a bit and a bin at a time.
struct Spec<'a> {
	data: &'a [u8],
	/// The next bit to read; zeros follow the data.
	at: usize,
	range: u32,
	offset: u32,
	ctx: [u8; CONTEXTS],
}

impl<'a> Spec<'a> {
	/// `None` when the first 9 bits are no valid `codIOffset` (9.3.1.2).
	fn new(data: &'a [u8], ctx: [u8; CONTEXTS]) -> Option<Self> {
		let mut spec = Self {
			data,
			at: 0,
			range: 510,
			offset: 0,
			ctx,
		};
		for _ in 0..9 {
			spec.offset = spec.offset << 1 | spec.bit();
		}
		(spec.offset < 510).then_some(spec)
	}

	fn bit(&mut self) -> u32 {
		let byte = self.data.get(self.at / 8).copied().unwrap_or(0);
		self.at += 1;
		u32::from(byte >> (7 - (self.at - 1) % 8)) & 1
	}

	/// Figure 9-34.
	fn renorm(&mut self) {
		while self.range < 256 {
			self.range <<= 1;
			self.offset = self.offset << 1 | self.bit();
		}
	}

	/// Figure 9-33.
	fn decision(&mut self, i: usize) -> bool {
		let (state, mut mps) = (usize::from(self.ctx[i] >> 1), self.ctx[i] & 1);
		let lps = u32::from(RANGE_LPS[state][(self.range >> 6 & 3) as usize]);
		self.range -= lps;
		let (bin, next) = if self.offset >= self.range {
			self.offset -= self.range;
			self.range = lps;
			let bin = 1 - mps;
			if state == 0 {
				mps = 1 - mps;
			}
			(bin, TRANS_LPS[state])
		} else {
			(mps, TRANS_MPS[state])
		};
		self.ctx[i] = next << 1 | mps;
		self.renorm();
		bin == 1
	}

	/// Figure 9-35.
	fn bypass(&mut self) -> bool {
		self.offset = self.offset << 1 | self.bit();
		let one = self.offset >= self.range;
		if one {
			self.offset -= self.range;
		}
		one
	}

	/// Figure 9-36.
	fn terminate(&mut self) -> bool {
		self.range -= 2;
		if self.offset >= self.range {
			return true;
		}
		self.renorm();
		false
	}

	/// `mvd_lX` (9.3.2.3, UEG3 with uCoff 9): `None` where out of range.
	fn mvd(&mut self, offset: usize, inc: usize) -> Option<i32> {
		let mut abs = 0;
		while abs < 9 && self.decision(offset + [inc, 3, 4, 5, 6][abs.min(4)]) {
			abs += 1;
		}
		let mut abs = abs as i32;
		if abs == 9 {
			let mut k = 3;
			while self.bypass() {
				abs += 1 << k;
				k += 1;
				if k > 16 {
					return None;
				}
			}
			for k in (0..k).rev() {
				abs += i32::from(self.bypass()) << k;
			}
		}
		let value = if abs != 0 && self.bypass() { -abs } else { abs };
		(-32768..=32767).contains(&value).then_some(value)
	}

	/// 7.3.5.3.3, with the contexts of 9.3.3.1.3 and the UEG0 binarization of 9.3.2.3: how many
	/// levels it read, or `None` for one out of range.
	fn residual(
		&mut self,
		size: usize,
		sig: &[usize],
		last: &[usize],
		abs: usize,
		dc: bool,
		out: &mut [i32],
	) -> Option<u8> {
		let mut significant = vec![false; size];
		let mut end = size - 1;
		for i in 0..size - 1 {
			significant[i] = self.decision(sig[i]);
			if significant[i] && self.decision(last[i]) {
				end = i;
				break;
			}
		}
		if end == size - 1 {
			significant[end] = true;
		}
		let (mut eq1, mut gt1) = (0, 0);
		for i in (0..=end).rev().filter(|&i| significant[i]) {
			let first = if gt1 != 0 { 0 } else { 4.min(1 + eq1) };
			let mut level = 1i64;
			if self.decision(abs + first) {
				let rest = abs + 5 + (4 - usize::from(dc)).min(gt1);
				level += 1;
				while level < 15 && self.decision(rest) {
					level += 1;
				}
				if level == 15 {
					let mut k = 0;
					while self.bypass() {
						level += 1 << k;
						k += 1;
						if k > 16 {
							return None;
						}
					}
					for k in (0..k).rev() {
						level += i64::from(self.bypass()) << k;
					}
				}
				gt1 += 1;
			} else {
				eq1 += 1;
			}
			// Past 16 bits a level is refused before its sign is read.
			if level > 1 << 15 {
				return None;
			}
			if self.bypass() {
				level = -level;
			}
			out[i] = i16::try_from(level).ok()?.into();
		}
		Some((eq1 + gt1) as u8)
	}
}

/// The xorshift64* generator: its next 64 bits.
fn next(state: &mut u64) -> u64 {
	*state ^= *state >> 12;
	*state ^= *state << 25;
	*state ^= *state >> 27;
	state.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// The states agree, and the bits each has loaded are the stream's.
fn assert_same(engine: &Engine, spec: &Spec) {
	assert_eq!(engine.consumed(), spec.at as u64);
	assert_eq!(engine.check_eof().is_err(), spec.at > 8 * spec.data.len());
}

/// Every kind of block, bypass bin, and terminating bin decodes as the spec's own engine does, on
/// random data of any length and past its end, through any split of the data into pieces.
#[test]
fn matches_spec() {
	const CATS: [Cat; 5] = [Cat::LumaDc, Cat::LumaAc, Cat::Luma, Cat::ChromaDc, Cat::ChromaAc];
	let mut rng = 0x9e37_79b9_7f4a_7c15;
	let (mut refused, mut long, mut terminated, mut far) = (0, 0, 0, 0);
	for round in 0..3000 {
		let len = 2 + next(&mut rng) as usize % 120;
		// Every third stream is mostly ones, as levels with long suffixes are.
		let data: Vec<u8> = (0..len)
			.map(|_| next(&mut rng) as u8 | if round % 3 == 0 { next(&mut rng) as u8 } else { 0 })
			.collect();
		let (column, qp) = (next(&mut rng) as usize % 4, next(&mut rng) as i32 % 52);
		let fresh = Engine::new(&data, 0, column, qp, true);
		let Ok(mut engine) = fresh else {
			assert!(Spec::new(&data, [0; CONTEXTS]).is_none());
			continue;
		};
		let mut initial = [0; CONTEXTS];
		for (i, state) in initial.iter_mut().enumerate() {
			let (m, n) = if i < TRANSFORM_8X8 {
				CABAC_INIT[i][column]
			} else {
				CABAC_INIT_8X8[i - TRANSFORM_8X8][column]
			};
			let product = i32::from(m) * qp.clamp(0, 51);
			let scaled = product / 16 - i32::from(product < 0 && product % 16 != 0);
			let pre = (scaled + i32::from(n)).clamp(1, 126);
			*state = if pre <= 63 {
				(2 * (63 - pre)) as u8
			} else {
				(2 * (pre - 64) + 1) as u8
			};
		}
		let mut spec = Spec::new(&data, initial).expect("a valid start");
		if round % 2 == 0 {
			// Any state is reachable, though these streams would rarely get to most.
			let ctx = std::array::from_fn(|_| (next(&mut rng) % 126) as u8);
			assert!(engine.set_contexts(&ctx));
			spec.ctx = ctx;
		}
		while spec.at <= 8 * len + 64 {
			assert_same(&engine, &spec);
			// An engine that has only the data so far, or a piece more, resumes to the same state.
			if next(&mut rng).is_multiple_of(4) && spec.at <= 8 * len {
				let arrived = spec.at.div_ceil(8);
				let arrived = arrived + next(&mut rng) as usize % (len - arrived + 1);
				let partial = Engine::resume(&data[..arrived], engine.save());
				engine = Engine::resume(&data, partial.save());
				assert_same(&engine, &spec);
			}
			match next(&mut rng) % 14 {
				0 => assert_eq!(engine.bypass(), spec.bypass()),
				1 => {
					let end = spec.terminate();
					assert_eq!(engine.terminate(), end);
					if end {
						terminated += 1;
						assert_eq!(engine.consumed(), spec.at as u64);
						break;
					}
				}
				2..=4 => {
					let (mut out, mut expected) = ([0; 64], [0; 64]);
					let sig = SIGNIFICANT_8X8.map(|i| TRANSFORM_8X8 + 3 + i);
					let last = LAST_8X8.map(|i| TRANSFORM_8X8 + 18 + i);
					let n = spec.residual(64, &sig, &last, TRANSFORM_8X8 + 27, false, &mut expected);
					let result = engine.residual8x8(&mut out);
					assert_eq!(result.is_ok(), n.is_some());
					if n.is_none() {
						refused += 1;
						break;
					}
					assert_eq!(ZIGZAG_8X8.map(|at| out[usize::from(at)]), expected);
				}
				5 | 6 => {
					let (offset, inc) = ([40, 47][next(&mut rng) as usize % 2], next(&mut rng) as usize % 3);
					let value = spec.mvd(offset, inc);
					let result = engine.mvd(offset, inc);
					assert_eq!(result.ok(), value);
					if value.is_none() {
						refused += 1;
						break;
					}
					far += usize::from(value.is_some_and(|v| v.abs() > 8));
				}
				kind => {
					let c = kind as usize % 5;
					let inc = next(&mut rng) as usize % 4;
					let size = [16, 15, 16, 4, 15][c];
					let (mut out, mut expected) = ([0; 16], [0; 16]);
					let n = if spec.decision(85 + 4 * c + inc) {
						let map = [0, 15, 29, 44, 47][c];
						let sig: Vec<usize> = (0..15).map(|i| 105 + map + i).collect();
						let last: Vec<usize> = (0..15).map(|i| 166 + map + i).collect();
						let levels = 227 + [0, 10, 20, 30, 39][c];
						spec.residual(size, &sig, &last, levels, c == 3, &mut expected)
					} else {
						Some(0)
					};
					let result = if engine.coded(CATS[c], inc) {
						engine.residual(CATS[c], &mut out)
					} else {
						Ok(0)
					};
					assert_eq!(result.as_ref().ok().copied(), n);
					if n.is_none() {
						refused += 1;
						break;
					}
					long += usize::from(out.iter().any(|v| v.abs() > 15));
					assert_eq!(out, expected);
				}
			}
		}
	}
	// The streams reach the paths that random data seldom does.
	assert!(
		refused > 0 && long > 100 && terminated > 100 && far > 100,
		"{refused} {long} {terminated} {far}"
	);
}

/// Levels stop at 16 bits, whose negative end reaches one further (7.4.5.3.3).
#[test]
fn level_limits() {
	// Every context all but sure of a 1, so a stream near zero is one coefficient with the
	// longest prefix. Its suffix and sign then grow with the stream, read as a number.
	let ctx = [62 << 1 | 1; CONTEXTS];
	let level = |stream: u64| {
		let data = stream.to_be_bytes();
		let mut spec = Spec::new(&data, ctx).expect("a valid start");
		// Any other bin, and any longer suffix, belongs to a stream past them all.
		let mut flags = [85, 105, 166, 228].into_iter().chain([232; 13]);
		if !flags.all(|i| spec.decision(i)) {
			return (u32::MAX, true);
		}
		let mut k = 0;
		while spec.bypass() {
			k += 1;
			if k > 16 {
				return (u32::MAX, true);
			}
		}
		let suffix = (0..k).fold(1u32, |suffix, _| suffix << 1 | u32::from(spec.bypass())) - 1;
		(15 + suffix, spec.bypass())
	};
	for (abs, negative, valid) in [
		(32767, false, true),
		(32767, true, true),
		(32768, false, false),
		(32768, true, true),
		(32769, false, false),
		(32769, true, false),
	] {
		let (mut low, mut high) = (0, 510 << (64 - 9));
		while low < high {
			let middle = low + (high - low) / 2;
			if level(middle) < (abs, negative) {
				low = middle + 1;
			} else {
				high = middle;
			}
		}
		assert_eq!(level(low), (abs, negative));
		let data = low.to_be_bytes();
		let mut engine = Engine::new(&data, 0, 0, 26, false).expect("a valid start");
		assert!(engine.set_contexts(&ctx));
		let mut out = [0; 16];
		assert!(engine.coded(Cat::LumaDc, 0));
		let result = engine.residual(Cat::LumaDc, &mut out);
		assert_eq!(result.is_ok(), valid, "{abs} {negative}");
		if valid {
			assert_eq!(out[0], if negative { -(abs as i32) } else { abs as i32 });
		}
	}
}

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
