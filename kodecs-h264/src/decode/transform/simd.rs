//! The inverse transforms four `i32` lanes at a time, in SSE2 or NEON, which every x86_64 or
//! aarch64 target has. The compiler finds the lanes but not the transposes between the passes, so
//! it vectorizes neither.
//!
//! Lanes of 32 bits hold every pass over the 16-bit coefficients `bounded` lets through, so damaged
//! input decodes as the scalar twins decode it. 16-bit ones would wrap.

#[cfg(target_arch = "aarch64")]
use neon::*;
#[cfg(target_arch = "x86_64")]
use sse2::*;

use super::Factors;

/// Half of the final division by 64, on the DC alone. No pass halves it, so it reaches every sample
/// whole and rounds each one.
const DC_ROUND: [i32; 4] = [32, 0, 0, 0];

/// [`Factors::apply`](super::Factors::apply) in lanes, or `None` where a level or a result is outside
/// 16 bits, as only damaged or extreme input has. From a 16-bit level, a result stays under
/// 32768 * 255 * 29 * 16, short of 2^32 by far more than 2^16, so none wraps to look like it fits.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
pub fn scale<const ROWS: usize>(
	level: impl Fn(usize) -> i32,
	factors: &Factors<ROWS>,
	dc: i32,
) -> Option<[[i32; 4]; ROWS]> {
	let shift = Shift::new(factors.shift);
	let bias = load(&[1 << 15; 4]);
	let mut biased = load(&[0; 4]);
	let mut d = [[0; 4]; ROWS];
	for (y, d) in d.iter_mut().enumerate() {
		let row = load(&[level(4 * y), level(4 * y + 1), level(4 * y + 2), level(4 * y + 3)]);
		let scaled = shift.apply(mul(row, load(&factors.rows[y])));
		// Biased, what fits 16 bits sets none above them.
		biased = or(biased, or(add(row, bias), add(scaled, bias)));
		*d = store(if y == 0 {
			add(scaled, load(&[dc, 0, 0, 0]))
		} else {
			scaled
		});
	}
	under::<16>(biased).then_some(d)
}

/// One pass of the 4x4 transform (8-338 to 8-345) over each lane.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn inverse4([d0, d1, d2, d3]: [Lanes; 4]) -> [Lanes; 4] {
	let e0 = add(d0, d2);
	let e1 = sub(d0, d2);
	let e2 = sub(shr::<1>(d1), d3);
	let e3 = add(d1, shr::<1>(d3));
	[add(e0, e3), add(e1, e2), sub(e1, e2), sub(e0, e3)]
}

/// One pass of the 8x8 transform (8-358 to 8-381) over each lane.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn inverse8([d0, d1, d2, d3, d4, d5, d6, d7]: [Lanes; 8]) -> [Lanes; 8] {
	let e0 = add(d0, d4);
	let e1 = sub(sub(d5, d3), add(d7, shr::<1>(d7)));
	let e2 = sub(d0, d4);
	let e3 = sub(add(d1, d7), add(d3, shr::<1>(d3)));
	let e4 = sub(shr::<1>(d2), d6);
	let e5 = add(sub(d7, d1), add(d5, shr::<1>(d5)));
	let e6 = add(d2, shr::<1>(d6));
	let e7 = add(add(d3, d5), add(d1, shr::<1>(d1)));
	let f0 = add(e0, e6);
	let f1 = add(e1, shr::<2>(e7));
	let f2 = add(e2, e4);
	let f3 = add(e3, shr::<2>(e5));
	let f4 = sub(e2, e4);
	let f5 = sub(shr::<2>(e3), e5);
	let f6 = sub(e0, e6);
	let f7 = sub(e7, shr::<2>(e1));
	[
		add(f0, f7),
		add(f2, f5),
		add(f4, f3),
		add(f6, f1),
		sub(f6, f1),
		sub(f4, f3),
		sub(f2, f5),
		sub(f0, f7),
	]
}

/// [`add4x4`](super::add4x4) in lanes.
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
pub fn add4x4(d: &[i32; 16], dst: &mut [u8], stride: usize) {
	let (rows, _) = d.as_chunks::<4>();
	let rows = [
		add(load(&rows[0]), load(&DC_ROUND)),
		load(&rows[1]),
		load(&rows[2]),
		load(&rows[3]),
	];
	// Rows first, as halving makes the order matter, with each row's coefficients in one lane.
	let [r0, r1, r2, r3] = inverse4(transpose(inverse4(transpose(rows))));
	for (i, (top, bottom)) in [(r0, r1), (r2, r3)].into_iter().enumerate() {
		let at = [2 * i * stride, (2 * i + 1) * stride];
		let row = |at: usize| u64::from(u32::from_le_bytes(*dst[at..].first_chunk().expect("4 samples")));
		let sum = add_residual(row(at[0]) | row(at[1]) << 32, top, bottom).to_le_bytes();
		let (sums, _) = sum.as_chunks::<4>();
		dst[at[0]..][..4].copy_from_slice(&sums[0]);
		dst[at[1]..][..4].copy_from_slice(&sums[1]);
	}
}

/// [`add8x8`](super::add8x8) in lanes.
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
pub fn add8x8(d: &[i32; 64], dst: &mut [u8], stride: usize) {
	let (quads, _) = d.as_chunks::<4>();
	// Columns 0 to 3 of four rows from `row`, or columns 4 to 7 with `right` 1.
	let square = |row: usize, right: usize| {
		transpose([
			load(&quads[2 * row + right]),
			load(&quads[2 * row + 2 + right]),
			load(&quads[2 * row + 4 + right]),
			load(&quads[2 * row + 6 + right]),
		])
	};
	// Rows first, as in `add4x4`, four of them a call.
	let ([mut d0, d1, d2, d3], [d4, d5, d6, d7]) = (square(0, 0), square(0, 1));
	d0 = add(d0, load(&DC_ROUND));
	let [a0, a1, a2, a3, a4, a5, a6, a7] = inverse8([d0, d1, d2, d3, d4, d5, d6, d7]);
	let ([d0, d1, d2, d3], [d4, d5, d6, d7]) = (square(4, 0), square(4, 1));
	let [b0, b1, b2, b3, b4, b5, b6, b7] = inverse8([d0, d1, d2, d3, d4, d5, d6, d7]);
	let columns = |top, bottom| {
		let ([d0, d1, d2, d3], [d4, d5, d6, d7]) = (transpose(top), transpose(bottom));
		inverse8([d0, d1, d2, d3, d4, d5, d6, d7])
	};
	let left = columns([a0, a1, a2, a3], [b0, b1, b2, b3]);
	let right = columns([a4, a5, a6, a7], [b4, b5, b6, b7]);
	for (i, (left, right)) in left.into_iter().zip(right).enumerate() {
		let row: &mut [u8; 8] = dst[i * stride..].first_chunk_mut().expect("8 samples");
		*row = add_residual(u64::from_le_bytes(*row), left, right).to_le_bytes();
	}
}

#[cfg(target_arch = "x86_64")]
mod sse2 {
	use core::arch::x86_64::*;

	pub type Lanes = __m128i;

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn load(v: &[i32; 4]) -> Lanes {
		_mm_set_epi32(v[3], v[2], v[1], v[0])
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn store(v: Lanes) -> [i32; 4] {
		// SAFETY: both are 16 bytes of plain integers.
		unsafe { core::mem::transmute(v) }
	}

	/// The products of `a`, within 16 bits, and `b`, from 0 to 32767.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn mul(a: Lanes, b: Lanes) -> Lanes {
		// The high halves' products are 0, as `b`'s are.
		_mm_madd_epi16(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn or(a: Lanes, b: Lanes) -> Lanes {
		_mm_or_si128(a, b)
	}

	/// Whether every lane is unsigned and under 2 to the `N`.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn under<const N: i32>(v: Lanes) -> bool {
		_mm_movemask_epi8(_mm_cmpeq_epi32(_mm_srli_epi32::<N>(v), _mm_setzero_si128())) == 0xffff
	}

	/// A shift left, or rounding, right.
	pub struct Shift {
		left: Lanes,
		round: Lanes,
		right: Lanes,
	}

	impl Shift {
		/// Left by `bits`, or right by their negation.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn new(bits: i32) -> Self {
			let right = (-bits).max(0);
			Self {
				left: _mm_cvtsi32_si128(bits.max(0)),
				round: _mm_set1_epi32((1 << right) >> 1),
				right: _mm_cvtsi32_si128(right),
			}
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn apply(&self, v: Lanes) -> Lanes {
			_mm_sra_epi32(_mm_add_epi32(_mm_sll_epi32(v, self.left), self.round), self.right)
		}
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn add(a: Lanes, b: Lanes) -> Lanes {
		_mm_add_epi32(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn sub(a: Lanes, b: Lanes) -> Lanes {
		_mm_sub_epi32(a, b)
	}

	/// An arithmetic shift right by `N`.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn shr<const N: i32>(v: Lanes) -> Lanes {
		_mm_srai_epi32::<N>(v)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn transpose([a, b, c, d]: [Lanes; 4]) -> [Lanes; 4] {
		let (ab, cd) = (_mm_unpacklo_epi32(a, b), _mm_unpacklo_epi32(c, d));
		let (ab_hi, cd_hi) = (_mm_unpackhi_epi32(a, b), _mm_unpackhi_epi32(c, d));
		[
			_mm_unpacklo_epi64(ab, cd),
			_mm_unpackhi_epi64(ab, cd),
			_mm_unpacklo_epi64(ab_hi, cd_hi),
			_mm_unpackhi_epi64(ab_hi, cd_hi),
		]
	}

	/// The eight samples of `samples`, first in its low byte, plus a 64th of `lo` and `hi`'s lanes,
	/// clipped to 8 bits. A pass of the 8x8 transform gains at most 7.375 and of the 4x4 one 3.5, so
	/// from 16-bit coefficients the sums fit 16 bits.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn add_residual(samples: u64, lo: Lanes, hi: Lanes) -> u64 {
		let samples = _mm_unpacklo_epi8(_mm_cvtsi64_si128(samples as i64), _mm_setzero_si128());
		let sum = _mm_add_epi16(samples, _mm_packs_epi32(shr::<6>(lo), shr::<6>(hi)));
		_mm_cvtsi128_si64(_mm_packus_epi16(sum, sum)) as u64
	}
}

#[cfg(target_arch = "aarch64")]
mod neon {
	use core::arch::aarch64::*;

	pub type Lanes = int32x4_t;

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn load(v: &[i32; 4]) -> Lanes {
		let pair = |lo: i32, hi: i32| vcreate_s32(u64::from(lo as u32) | u64::from(hi as u32) << 32);
		vcombine_s32(pair(v[0], v[1]), pair(v[2], v[3]))
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn store(v: Lanes) -> [i32; 4] {
		// SAFETY: both are 16 bytes of plain integers.
		unsafe { core::mem::transmute(v) }
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn mul(a: Lanes, b: Lanes) -> Lanes {
		vmulq_s32(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn or(a: Lanes, b: Lanes) -> Lanes {
		vorrq_s32(a, b)
	}

	/// Whether every lane is unsigned and under 2 to the `N`.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn under<const N: i32>(v: Lanes) -> bool {
		vmaxvq_u32(vreinterpretq_u32_s32(v)) >> N == 0
	}

	/// A shift left, or rounding, right.
	pub struct Shift(Lanes);

	impl Shift {
		/// Left by `bits`, or right by their negation.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn new(bits: i32) -> Self {
			Self(vdupq_n_s32(bits))
		}

		#[inline]
		#[target_feature(enable = "neon")]
		pub fn apply(&self, v: Lanes) -> Lanes {
			vrshlq_s32(v, self.0)
		}
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn add(a: Lanes, b: Lanes) -> Lanes {
		vaddq_s32(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn sub(a: Lanes, b: Lanes) -> Lanes {
		vsubq_s32(a, b)
	}

	/// An arithmetic shift right by `N`.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn shr<const N: i32>(v: Lanes) -> Lanes {
		vshrq_n_s32::<N>(v)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn transpose([a, b, c, d]: [Lanes; 4]) -> [Lanes; 4] {
		let wide = |v| vreinterpretq_s64_s32(v);
		let (ab, cd) = (vtrnq_s32(a, b), vtrnq_s32(c, d));
		let even = (wide(ab.0), wide(cd.0));
		let odd = (wide(ab.1), wide(cd.1));
		[
			vtrn1q_s64(even.0, even.1),
			vtrn1q_s64(odd.0, odd.1),
			vtrn2q_s64(even.0, even.1),
			vtrn2q_s64(odd.0, odd.1),
		]
		.map(|v| vreinterpretq_s32_s64(v))
	}

	/// The eight samples of `samples`, first in its low byte, plus a 64th of `lo` and `hi`'s lanes,
	/// clipped to 8 bits. A pass of the 8x8 transform gains at most 7.375 and of the 4x4 one 3.5, so
	/// from 16-bit coefficients the sums fit 16 bits.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn add_residual(samples: u64, lo: Lanes, hi: Lanes) -> u64 {
		let residual = vreinterpretq_u16_s16(vcombine_s16(vshrn_n_s32::<6>(lo), vshrn_n_s32::<6>(hi)));
		let sum = vqmovun_s16(vreinterpretq_s16_u16(vaddw_u8(residual, vcreate_u8(samples))));
		vget_lane_u64::<0>(vreinterpret_u64_u8(sum))
	}
}
