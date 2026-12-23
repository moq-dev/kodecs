//! The encoder's cost and quantization kernels, each over a [`Strip`]: four 4x4 blocks side by
//! side, as many samples as a vector register holds.
//!
//! [`portable`] is Rust the compiler vectorizes for any target, `avx2` and `neon` the same steps in
//! `core::arch` intrinsics, which take and return values rather than pointers. The tests hold each
//! to scalar twins written from the equations.

use super::transform::QUANT;
use crate::decode::tables::{NORM_CLASS, ZIGZAG};

/// Four rows of 16 samples: four 4x4 blocks side by side.
pub type Strip = [[u8; 16]; 4];

/// A block's samples in a plane, `stride` apart by row, from its top-left one.
#[derive(Debug, Clone, Copy)]
pub struct Block<'a> {
	pub data: &'a [u8],
	pub stride: usize,
}

impl<'a> Block<'a> {
	/// Row `y`'s first `W` samples.
	#[inline(always)]
	pub fn row<const W: usize>(&self, y: usize) -> &'a [u8; W] {
		self.data[y * self.stride..][..W].try_into().expect("W samples")
	}

	/// The strip of a 16-wide block from row `y`.
	#[inline(always)]
	pub fn strip(&self, y: usize) -> Strip {
		std::array::from_fn(|j| *self.row(y + j))
	}

	/// An 8x8 block's four 4x4 blocks, in raster order.
	pub fn quarters(&self) -> Strip {
		std::array::from_fn(|j| {
			let mut row = [0; 16];
			row[..8].copy_from_slice(self.row::<8>(j));
			row[8..].copy_from_slice(self.row::<8>(4 + j));
			row
		})
	}

	/// The four 4x4 blocks on a 16x16 block's diagonal.
	pub fn diagonal(&self) -> Strip {
		let mut strip = [[0; 16]; 4];
		for (j, row) in strip.iter_mut().enumerate() {
			for (b, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
				out.copy_from_slice(&self.row::<16>(4 * b + j)[4 * b..4 * b + 4]);
			}
		}
		strip
	}

	/// A 4x4 block, four times.
	pub fn repeated(&self) -> Strip {
		std::array::from_fn(|j| {
			let mut row = [[0; 4]; 4];
			row.fill(*self.row(j));
			*row.as_flattened().first_chunk().expect("16 samples")
		})
	}
}

/// How a QP quantizes a strip's coefficients.
#[derive(Debug, Clone)]
pub struct Quant {
	/// Each row's multipliers, repeated across its blocks.
	scale: [[u16; 16]; 4],
	/// The right shift after multiplying.
	bits: u32,
}

impl Quant {
	/// Quantization at `qp`, of every coefficient or, where the DC is coded apart, of the AC ones,
	/// leaving the DC level 0.
	pub fn new(qp: i32, dc: bool) -> Self {
		let quant = &QUANT[(qp % 6) as usize];
		let mut scale: [[u16; 16]; 4] =
			std::array::from_fn(|y| std::array::from_fn(|x| quant[NORM_CLASS[4 * y + x % 4] as usize] as u16));
		if !dc {
			for x in (0..16).step_by(4) {
				scale[0][x] = 0;
			}
		}
		Self {
			scale,
			bits: 15 + (qp / 6) as u32,
		}
	}

	/// A third of a step, which rounds a level up from two thirds, as intra blocks favour.
	fn round(&self) -> u32 {
		(1 << self.bits) / 3
	}
}

/// A strip's quantized levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Levels {
	/// The levels, each block's in raster order at its place in the strip.
	pub rows: [[i16; 16]; 4],
	/// Each block's DC coefficient, not quantized.
	pub dc: [i32; 4],
	/// Which blocks have a level other than 0, a bit each.
	pub coded: u8,
}

impl Levels {
	/// Writes block `b`'s levels from scan position `first` on into `out`, returning how many
	/// aren't 0.
	pub fn scan(&self, b: usize, first: usize, out: &mut [i32; 16]) -> u8 {
		*out = [0; 16];
		if self.coded >> b & 1 == 0 {
			return 0;
		}
		let mut count = 0;
		for (out, &at) in out.iter_mut().zip(&ZIGZAG[first..]) {
			let at = usize::from(at);
			*out = self.rows[at / 4][4 * b + at % 4].into();
			count += u8::from(*out != 0);
		}
		count
	}
}

/// The kernels this CPU runs, chosen once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kernels(Set);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set {
	Portable,
	/// Only where the CPU has AVX2, which the calls into it rely on.
	#[cfg(target_arch = "x86_64")]
	Avx2,
	#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
	Neon,
}

impl Kernels {
	/// Every set this CPU runs, fastest first.
	fn all() -> impl Iterator<Item = Self> {
		[
			#[cfg(target_arch = "x86_64")]
			std::is_x86_feature_detected!("avx2").then_some(Set::Avx2),
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Some(Set::Neon),
			Some(Set::Portable),
		]
		.into_iter()
		.flatten()
		.map(Self)
	}

	/// The fastest kernels this CPU runs.
	pub fn detect() -> Self {
		Self::all().next().expect("the portable kernels run everywhere")
	}

	/// Each block's SATD: the sum of its absolute Hadamard-transformed differences, halved, a
	/// closer estimate of the bits a residual costs than their plain sum.
	pub fn satd(self, a: &Strip, b: &Strip) -> [u32; 4] {
		match self.0 {
			Set::Portable => portable::satd(a, b),
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			#[cfg(target_arch = "x86_64")]
			Set::Avx2 => unsafe { avx2::satd(a, b) },
			// SAFETY: the target has NEON, by the `cfg`.
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Set::Neon => unsafe { neon::satd(a, b) },
		}
	}

	/// The SATD of a 16x16 block.
	pub fn satd16(self, a: Block<'_>, b: Block<'_>) -> u32 {
		match self.0 {
			Set::Portable => portable::satd16(a, b),
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			#[cfg(target_arch = "x86_64")]
			Set::Avx2 => unsafe { avx2::satd16(a, b) },
			// SAFETY: the target has NEON, by the `cfg`.
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Set::Neon => unsafe { neon::satd16(a, b) },
		}
	}

	/// The sum of absolute differences of a 16x16 block, a cruder and cheaper cost than
	/// [`satd16`](Self::satd16). The compiler finds each target's own instruction for it.
	pub fn sad16(self, a: Block<'_>, b: Block<'_>) -> u32 {
		(0..16)
			.map(|y| {
				let (a, b): (&[u8; 16], &[u8; 16]) = (a.row(y), b.row(y));
				a.iter().zip(b).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum::<u32>()
			})
			.sum()
	}

	/// The core transform of `src` less `pred`, quantized.
	pub fn quantize(self, src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
		match self.0 {
			Set::Portable => portable::quantize(src, pred, quant),
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			#[cfg(target_arch = "x86_64")]
			Set::Avx2 => unsafe { avx2::quantize(src, pred, quant) },
			// SAFETY: the target has NEON, by the `cfg`.
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Set::Neon => unsafe { neon::quantize(src, pred, quant) },
		}
	}
}

mod portable {
	use super::{Block, Levels, Quant, Strip};

	type Rows = [[i16; 16]; 4];

	#[inline(always)]
	fn difference(a: &Strip, b: &Strip) -> Rows {
		std::array::from_fn(|y| std::array::from_fn(|x| i16::from(a[y][x]) - i16::from(b[y][x])))
	}

	/// Transposes each block.
	#[inline(always)]
	fn transpose(rows: &Rows) -> Rows {
		std::array::from_fn(|y| std::array::from_fn(|x| rows[x % 4][x - x % 4 + y]))
	}

	#[inline(always)]
	fn zip(a: &[i16; 16], b: &[i16; 16], f: impl Fn(i16, i16) -> i16) -> [i16; 16] {
		std::array::from_fn(|x| f(a[x], b[x]))
	}

	#[inline(always)]
	pub fn satd(a: &Strip, b: &Strip) -> [u32; 4] {
		let [a, b, c, d] = &difference(a, b);
		let (s, t) = (zip(a, b, |a, b| a + b), zip(a, b, |a, b| a - b));
		let (u, v) = (zip(c, d, |c, d| c + d), zip(c, d, |c, d| c - d));
		let [a, b, c, d] = &transpose(&[
			zip(&s, &u, |a, b| a + b),
			zip(&s, &u, |a, b| a - b),
			zip(&t, &v, |a, b| a + b),
			zip(&t, &v, |a, b| a - b),
		]);
		// |a + b| + |a - b| is twice the larger of |a| and |b|, which halving takes back.
		let larger = |a: i16, b: i16| a.abs().max(b.abs());
		let sums = zip(
			&zip(&zip(a, b, |a, b| a + b), &zip(c, d, |c, d| c + d), larger),
			&zip(&zip(a, b, |a, b| a - b), &zip(c, d, |c, d| c - d), larger),
			|a, b| a + b,
		);
		std::array::from_fn(|b| (0..4).map(|i| sums[4 * b + i] as u32).sum())
	}

	pub fn satd16(a: Block<'_>, b: Block<'_>) -> u32 {
		(0..16).step_by(4).flat_map(|y| satd(&a.strip(y), &b.strip(y))).sum()
	}

	/// One dimension of the core transform, down the columns.
	#[inline(always)]
	fn core([x0, x1, x2, x3]: &Rows) -> Rows {
		let (a, b) = (zip(x0, x3, |x, y| x + y), zip(x1, x2, |x, y| x + y));
		let (c, d) = (zip(x1, x2, |x, y| x - y), zip(x0, x3, |x, y| x - y));
		[
			zip(&a, &b, |a, b| a + b),
			zip(&d, &c, |d, c| 2 * d + c),
			zip(&a, &b, |a, b| a - b),
			zip(&d, &c, |d, c| d - 2 * c),
		]
	}

	pub fn quantize(src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
		let w = core(&transpose(&core(&transpose(&difference(src, pred)))));
		let round = quant.round();
		let rows: Rows = std::array::from_fn(|y| {
			std::array::from_fn(|x| {
				let magnitude = u32::from(w[y][x].unsigned_abs()) * u32::from(quant.scale[y][x]) + round;
				let level = (magnitude >> quant.bits) as i16;
				if w[y][x] < 0 { -level } else { level }
			})
		});
		let mut coded = 0;
		for b in 0..4 {
			let any = rows.iter().any(|row| row[4 * b..4 * b + 4] != [0; 4]);
			coded |= u8::from(any) << b;
		}
		Levels {
			rows,
			dc: std::array::from_fn(|b| w[0][4 * b].into()),
			coded,
		}
	}
}

/// Every function is safe to call from a CPU with AVX2.
#[cfg(target_arch = "x86_64")]
mod avx2 {
	use core::arch::x86_64::*;

	use super::{Block, Levels, Quant, Strip};

	#[inline]
	#[target_feature(enable = "avx2")]
	fn load(row: &[u8; 16]) -> __m128i {
		let v = u128::from_le_bytes(*row);
		_mm_set_epi64x((v >> 64) as i64, v as i64)
	}

	#[inline]
	#[target_feature(enable = "avx2")]
	fn difference(a: &Strip, b: &Strip) -> [__m256i; 4] {
		let wide = |row| _mm256_cvtepu8_epi16(load(row));
		[
			_mm256_sub_epi16(wide(&a[0]), wide(&b[0])),
			_mm256_sub_epi16(wide(&a[1]), wide(&b[1])),
			_mm256_sub_epi16(wide(&a[2]), wide(&b[2])),
			_mm256_sub_epi16(wide(&a[3]), wide(&b[3])),
		]
	}

	/// Each block's columns 0 and 1 side by side, then its columns 2 and 3, for the even blocks and
	/// then for the odd ones.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn columns([r0, r1, r2, r3]: [__m256i; 4]) -> [__m256i; 4] {
		let (even01, odd01) = (_mm256_unpacklo_epi16(r0, r1), _mm256_unpackhi_epi16(r0, r1));
		let (even23, odd23) = (_mm256_unpacklo_epi16(r2, r3), _mm256_unpackhi_epi16(r2, r3));
		[
			_mm256_unpacklo_epi32(even01, even23),
			_mm256_unpackhi_epi32(even01, even23),
			_mm256_unpacklo_epi32(odd01, odd23),
			_mm256_unpackhi_epi32(odd01, odd23),
		]
	}

	/// Transposes each block.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn transpose(rows: [__m256i; 4]) -> [__m256i; 4] {
		let [even01, even23, odd01, odd23] = columns(rows);
		[
			_mm256_unpacklo_epi64(even01, odd01),
			_mm256_unpackhi_epi64(even01, odd01),
			_mm256_unpacklo_epi64(even23, odd23),
			_mm256_unpackhi_epi64(even23, odd23),
		]
	}

	/// Each block's SATD as four words that sum to it.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn satd_words(a: &Strip, b: &Strip) -> __m256i {
		let [a, b, c, d] = difference(a, b);
		let (s, t) = (_mm256_add_epi16(a, b), _mm256_sub_epi16(a, b));
		let (u, v) = (_mm256_add_epi16(c, d), _mm256_sub_epi16(c, d));
		let [even01, even23, odd01, odd23] = columns([
			_mm256_add_epi16(s, u),
			_mm256_sub_epi16(s, u),
			_mm256_add_epi16(t, v),
			_mm256_sub_epi16(t, v),
		]);
		let sum = |x, y| _mm256_abs_epi16(_mm256_add_epi16(x, y));
		let less = |x, y| _mm256_abs_epi16(_mm256_sub_epi16(x, y));
		// |a + b| + |a - b| is twice the larger of |a| and |b|, which halving takes back.
		let larger = |even, odd| _mm256_max_epi16(_mm256_unpacklo_epi64(even, odd), _mm256_unpackhi_epi64(even, odd));
		_mm256_add_epi16(
			larger(sum(even01, even23), sum(odd01, odd23)),
			larger(less(even01, even23), less(odd01, odd23)),
		)
	}

	#[target_feature(enable = "avx2")]
	pub fn satd(a: &Strip, b: &Strip) -> [u32; 4] {
		let pairs = _mm256_madd_epi16(satd_words(a, b), _mm256_set1_epi16(1));
		let blocks = _mm256_add_epi32(pairs, _mm256_srli_epi64::<32>(pairs));
		[
			_mm256_extract_epi32::<0>(blocks) as u32,
			_mm256_extract_epi32::<2>(blocks) as u32,
			_mm256_extract_epi32::<4>(blocks) as u32,
			_mm256_extract_epi32::<6>(blocks) as u32,
		]
	}

	/// The sum of the 32-bit lanes.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn total(v: __m256i) -> u32 {
		let v = _mm_add_epi32(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
		let v = _mm_add_epi32(v, _mm_unpackhi_epi64(v, v));
		(_mm_cvtsi128_si32(v) as u32).wrapping_add(_mm_extract_epi32::<1>(v) as u32)
	}

	#[target_feature(enable = "avx2")]
	pub fn satd16(a: Block<'_>, b: Block<'_>) -> u32 {
		let mut sum = _mm256_setzero_si256();
		for y in (0..16).step_by(4) {
			let words = satd_words(&a.strip(y), &b.strip(y));
			sum = _mm256_add_epi32(sum, _mm256_madd_epi16(words, _mm256_set1_epi16(1)));
		}
		total(sum)
	}

	/// One dimension of the core transform, down the columns.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn core([x0, x1, x2, x3]: [__m256i; 4]) -> [__m256i; 4] {
		let (a, b) = (_mm256_add_epi16(x0, x3), _mm256_add_epi16(x1, x2));
		let (c, d) = (_mm256_sub_epi16(x1, x2), _mm256_sub_epi16(x0, x3));
		[
			_mm256_add_epi16(a, b),
			_mm256_add_epi16(_mm256_add_epi16(d, d), c),
			_mm256_sub_epi16(a, b),
			_mm256_sub_epi16(d, _mm256_add_epi16(c, c)),
		]
	}

	#[target_feature(enable = "avx2")]
	pub fn quantize(src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
		let w = core(transpose(core(transpose(difference(src, pred)))));
		let round = _mm256_set1_epi32(quant.round() as i32);
		let bits = _mm_cvtsi32_si128(quant.bits as i32);
		let mut levels = Levels {
			rows: [[0; 16]; 4],
			dc: [
				_mm256_extract_epi16::<0>(w[0]) as i16,
				_mm256_extract_epi16::<4>(w[0]) as i16,
				_mm256_extract_epi16::<8>(w[0]) as i16,
				_mm256_extract_epi16::<12>(w[0]) as i16,
			]
			.map(i32::from),
			coded: 0,
		};
		let mut any = _mm256_setzero_si256();
		for ((w, scale), out) in w.into_iter().zip(&quant.scale).zip(&mut levels.rows) {
			let scale = words(scale);
			let magnitude = _mm256_abs_epi16(w);
			let (lo, hi) = (
				_mm256_mullo_epi16(magnitude, scale),
				_mm256_mulhi_epu16(magnitude, scale),
			);
			let shift = |product| _mm256_srl_epi32(_mm256_add_epi32(product, round), bits);
			let level = _mm256_packs_epi32(
				shift(_mm256_unpacklo_epi16(lo, hi)),
				shift(_mm256_unpackhi_epi16(lo, hi)),
			);
			any = _mm256_or_si256(any, level);
			let level = _mm256_sign_epi16(level, w);
			let quads = [
				_mm256_extract_epi64::<0>(level),
				_mm256_extract_epi64::<1>(level),
				_mm256_extract_epi64::<2>(level),
				_mm256_extract_epi64::<3>(level),
			];
			for (out, quad) in out.as_chunks_mut::<4>().0.iter_mut().zip(quads) {
				*out = std::array::from_fn(|i| (quad >> (16 * i)) as i16);
			}
		}
		let zero = _mm256_cmpeq_epi64(any, _mm256_setzero_si256());
		levels.coded = !_mm256_movemask_pd(_mm256_castsi256_pd(zero)) as u8 & 15;
		levels
	}

	#[inline]
	#[target_feature(enable = "avx2")]
	fn words(v: &[u16; 16]) -> __m256i {
		let quad = |i: usize| (0..4).fold(0u64, |quad, j| quad | u64::from(v[4 * i + j]) << (16 * j)) as i64;
		_mm256_set_epi64x(quad(3), quad(2), quad(1), quad(0))
	}
}

/// Every function is safe to call from a target with NEON. A register holds half a strip's row.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon {
	use core::arch::aarch64::*;

	use super::{Block, Levels, Quant, Strip};

	/// The left or right half of a strip, two blocks, widened to words, `a` less `b`.
	#[inline]
	#[target_feature(enable = "neon")]
	fn difference(a: &Strip, b: &Strip, half: usize) -> [int16x8_t; 4] {
		let load = |strip: &Strip, y: usize| {
			vcreate_u8(u64::from_le_bytes(
				*strip[y][8 * half..].first_chunk().expect("8 samples"),
			))
		};
		let row = |y| vreinterpretq_s16_u16(vsubl_u8(load(a, y), load(b, y)));
		[row(0), row(1), row(2), row(3)]
	}

	/// Transposes each block.
	#[inline]
	#[target_feature(enable = "neon")]
	fn transpose([r0, r1, r2, r3]: [int16x8_t; 4]) -> [int16x8_t; 4] {
		let wide = |v| vreinterpretq_s32_s16(v);
		let (top, bottom) = (vtrnq_s16(r0, r1), vtrnq_s16(r2, r3));
		let even = vtrnq_s32(wide(top.0), wide(bottom.0));
		let odd = vtrnq_s32(wide(top.1), wide(bottom.1));
		[even.0, odd.0, even.1, odd.1].map(|v| vreinterpretq_s16_s32(v))
	}

	/// Two blocks' SATD.
	#[inline]
	#[target_feature(enable = "neon")]
	fn satd_half(a: &Strip, b: &Strip, half: usize) -> uint32x2_t {
		let [a, b, c, d] = difference(a, b, half);
		let (s, t) = (vaddq_s16(a, b), vsubq_s16(a, b));
		let (u, v) = (vaddq_s16(c, d), vsubq_s16(c, d));
		let [a, b, c, d] = transpose([vaddq_s16(s, u), vsubq_s16(s, u), vaddq_s16(t, v), vsubq_s16(t, v)]);
		// |a + b| + |a - b| is twice the larger of |a| and |b|, which halving takes back.
		let larger = |a, b| vmaxq_s16(vabsq_s16(a), vabsq_s16(b));
		let sums = vaddq_s16(
			larger(vaddq_s16(a, b), vaddq_s16(c, d)),
			larger(vsubq_s16(a, b), vsubq_s16(c, d)),
		);
		let pairs = vpaddlq_s16(sums);
		vreinterpret_u32_s32(vpadd_s32(vget_low_s32(pairs), vget_high_s32(pairs)))
	}

	#[target_feature(enable = "neon")]
	pub fn satd(a: &Strip, b: &Strip) -> [u32; 4] {
		let (left, right) = (satd_half(a, b, 0), satd_half(a, b, 1));
		[
			vget_lane_u32::<0>(left),
			vget_lane_u32::<1>(left),
			vget_lane_u32::<0>(right),
			vget_lane_u32::<1>(right),
		]
	}

	#[target_feature(enable = "neon")]
	pub fn satd16(a: Block<'_>, b: Block<'_>) -> u32 {
		let mut sum = vdup_n_u32(0);
		for y in (0..16).step_by(4) {
			let (a, b) = (a.strip(y), b.strip(y));
			sum = vadd_u32(sum, vadd_u32(satd_half(&a, &b, 0), satd_half(&a, &b, 1)));
		}
		vaddv_u32(sum)
	}

	/// One dimension of the core transform, down the columns.
	#[inline]
	#[target_feature(enable = "neon")]
	fn core([x0, x1, x2, x3]: [int16x8_t; 4]) -> [int16x8_t; 4] {
		let (a, b) = (vaddq_s16(x0, x3), vaddq_s16(x1, x2));
		let (c, d) = (vsubq_s16(x1, x2), vsubq_s16(x0, x3));
		[
			vaddq_s16(a, b),
			vaddq_s16(vaddq_s16(d, d), c),
			vsubq_s16(a, b),
			vsubq_s16(d, vaddq_s16(c, c)),
		]
	}

	#[target_feature(enable = "neon")]
	pub fn quantize(src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
		let round = vdupq_n_u32(quant.round());
		// A negative left shift is a right one.
		let bits = vdupq_n_s32(-(quant.bits as i32));
		let mut levels = Levels {
			rows: [[0; 16]; 4],
			dc: [0; 4],
			coded: 0,
		};
		for half in 0..2 {
			let w = core(transpose(core(transpose(difference(src, pred, half)))));
			levels.dc[2 * half] = vgetq_lane_s16::<0>(w[0]).into();
			levels.dc[2 * half + 1] = vgetq_lane_s16::<4>(w[0]).into();
			let mut any = vdupq_n_s16(0);
			for ((w, scale), out) in w.into_iter().zip(&quant.scale).zip(&mut levels.rows) {
				// Both halves' multipliers are the same.
				let word = |i: usize| u64::from(scale[i]) | u64::from(scale[i + 1]) << 16;
				let scale = vcreate_u16(word(0) | word(2) << 32);
				let magnitude = vreinterpretq_u16_s16(vabsq_s16(w));
				let shift = |product| vmovn_u32(vshlq_u32(vaddq_u32(product, round), bits));
				let level = vreinterpretq_s16_u16(vcombine_u16(
					shift(vmull_u16(vget_low_u16(magnitude), scale)),
					shift(vmull_u16(vget_high_u16(magnitude), scale)),
				));
				any = vorrq_s16(any, level);
				let level = vreinterpretq_u64_s16(vbslq_s16(vcltzq_s16(w), vnegq_s16(level), level));
				let quads = [vgetq_lane_u64::<0>(level), vgetq_lane_u64::<1>(level)];
				for (b, quad) in quads.into_iter().enumerate() {
					let at = 8 * half + 4 * b;
					let row: [i16; 4] = std::array::from_fn(|i| (quad >> (16 * i)) as i16);
					out[at..at + 4].copy_from_slice(&row);
				}
			}
			let any = vreinterpretq_u64_s16(any);
			let coded = u8::from(vgetq_lane_u64::<0>(any) != 0) | u8::from(vgetq_lane_u64::<1>(any) != 0) << 1;
			levels.coded |= coded << (2 * half);
		}
		levels
	}
}

#[cfg(test)]
mod test;
