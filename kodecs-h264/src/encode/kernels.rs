//! The encoder's cost and quantization kernels, each over a [`Strip`]: four 4x4 blocks side by
//! side, as many samples as a vector register holds.
//!
//! [`portable`] is Rust the compiler vectorizes for any target, while `avx2` and `neon` provide the
//! interpolation steps in `core::arch` intrinsics. The proven Rattle runtime owns SATD, forward
//! transforms, and quantization. The tests hold each kernel to scalar twins written from the
//! equations.

use crate::decode::tables::ZIGZAG;

/// Four rows of 16 samples: four 4x4 blocks side by side.
pub type Strip = [[u8; 16]; 4];

/// The sums of the samples of a 16x16 block's 16 rows, or of its columns.
pub type Sums = [u16; 16];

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

	/// The sums of a 16x16 block's rows, then of its columns.
	pub fn sums(&self) -> (Sums, Sums) {
		let mut columns = [0; 16];
		let rows = std::array::from_fn(|y| {
			let row = self.row::<16>(y);
			for (sum, &sample) in columns.iter_mut().zip(row) {
				*sum += u16::from(sample);
			}
			row.iter().map(|&sample| u16::from(sample)).sum()
		});
		(rows, columns)
	}

	/// How many of a 16x16 block's samples equal the one to their left, of 240.
	pub fn repeats(&self) -> u32 {
		let mut columns = [0u8; 16];
		for y in 0..16 {
			let row = self.row::<16>(y);
			let mut left = [row[0]; 16];
			left[1..].copy_from_slice(&row[..15]);
			for ((sum, a), b) in columns.iter_mut().zip(row).zip(&left) {
				*sum += u8::from(a == b);
			}
		}
		// The first of each row was compared with itself.
		columns.into_iter().map(u32::from).sum::<u32>() - 16
	}

	/// The sum of a 16x16 block's absolute differences from its mean.
	pub fn deviation(&self) -> u32 {
		let mean = (self.sums().0.iter().map(|&s| u32::from(s)).sum::<u32>() / 256) as u8;
		(0..16)
			.map(|y| {
				self.row::<16>(y)
					.iter()
					.map(|&s| u32::from(s.abs_diff(mean)))
					.sum::<u32>()
			})
			.sum()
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

/// The [`Quant`] rounding of intra blocks.
pub const INTRA: u32 = 3;

/// How a QP quantizes a strip's coefficients.
#[derive(Debug, Clone)]
pub struct Quant {
	/// The quantizer parameter, in the range accepted by the Rattle kernel.
	qp: u8,
	/// Whether the DC coefficient is coded with the block's levels.
	dc: bool,
	/// The denominator of the rounding fraction.
	rounding: u32,
}

impl Quant {
	/// Quantization at `qp`, of every coefficient or, where the DC is coded apart, of the AC ones,
	/// leaving the DC level 0. A level rounds up over its last `1 / rounding`: a third, [`INTRA`], suits
	/// intra residuals, and less suits ones likelier to be 0.
	pub fn new(qp: i32, dc: bool, rounding: u32) -> Self {
		Self {
			qp: qp as u8,
			dc,
			rounding,
		}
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
		let _ = self;
		portable::satd(a, b)
	}

	/// The SATD of an 8x8 block.
	pub fn satd8(self, a: Block<'_>, b: Block<'_>) -> u32 {
		let _ = self;
		portable::satd(&a.quarters(), &b.quarters()).iter().sum()
	}

	/// The SATD of a 16x16 block, or its upper half's where that is `limit` or more.
	pub fn satd16(self, a: Block<'_>, b: Block<'_>, limit: u32) -> u32 {
		let _ = self;
		portable::satd16(a, b, limit)
	}

	/// The sum of absolute differences of each 8x8 quadrant of a 16x16 block, a cruder and cheaper
	/// cost than [`satd16`](Self::satd16). The compiler finds NEON's own instruction for it.
	pub fn sads(self, a: Block<'_>, b: Block<'_>) -> [u32; 4] {
		#[cfg(target_arch = "x86_64")]
		if self.0 == Set::Avx2 {
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			return unsafe { avx2::sads(a, b) };
		}
		let (mut upper, mut sums) = ([0; 2], [0u32; 2]);
		// One loop from the first row, whose places the compiler then finds by adding.
		for y in 0..16 {
			if y == 8 {
				upper = sums;
			}
			let (a, b) = (a.row::<16>(y).as_chunks::<8>().0, b.row::<16>(y).as_chunks::<8>().0);
			for (sum, (a, b)) in sums.iter_mut().zip(a.iter().zip(b)) {
				*sum += a.iter().zip(b).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum::<u32>();
			}
		}
		[upper[0], upper[1], sums[0] - upper[0], sums[1] - upper[1]]
	}

	/// The [`Taps`] of a row's half samples `b`, which `row` is from two samples before to three after.
	pub fn across(self, row: &[u8], sums: &mut [Taps]) {
		match self.0 {
			Set::Portable => portable::across(row, sums),
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			#[cfg(target_arch = "x86_64")]
			Set::Avx2 => unsafe { avx2::across(row, sums) },
			// SAFETY: the target has NEON, by the `cfg`.
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Set::Neon => unsafe { neon::across(row, sums) },
		}
	}

	/// The half samples right of a row's whole ones, below them, and between four: `b`, `h`, and `j`
	/// (8.4.2.2.1). `rows` are the samples of the row, those of the two above it and the three below, and
	/// `sums` what [`across`](Self::across) gives of each.
	pub fn halves(self, rows: [&[u8]; 6], sums: [&[Taps]; 6], out: [&mut [u8]; 3]) {
		match self.0 {
			Set::Portable => portable::halves(rows, sums, out),
			// SAFETY: `all` offers the set only where the CPU has AVX2.
			#[cfg(target_arch = "x86_64")]
			Set::Avx2 => unsafe { avx2::halves(rows, sums, out) },
			// SAFETY: the target has NEON, by the `cfg`.
			#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
			Set::Neon => unsafe { neon::halves(rows, sums, out) },
		}
	}

	/// The core transform of `src` less `pred`, quantized.
	pub fn quantize(self, src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
		let _ = self;
		// Keep the public encoder kernel independent of the CPU dispatch set. The
		// generated Rattle runtime owns both the forward transform and quantizer,
		// so AVX2 and NEON sets cannot silently select a handwritten transform.
		let coefficients = crate::api::forward16x4(src.as_flattened(), 16, pred.as_flattened(), 16)
			.expect("the fixed-size strip fits the Rattle forward kernel");
		let dc = coefficients.map(|it| i32::from(it.raster()[0]));
		let levels = crate::api::quant16x4_round(coefficients, quant.qp, !quant.dc, quant.rounding)
			.expect("the encoder's quantizer is valid for the Rattle kernel");
		let mut out = Levels {
			rows: [[0; 16]; 4],
			dc,
			coded: 0,
		};
		for (b, levels) in levels.iter().enumerate() {
			let scan = levels.scan();
			let first = usize::from(!quant.dc);
			for i in first..16 {
				let at = usize::from(ZIGZAG[i]);
				out.rows[at / 4][4 * b + at % 4] = scan[i - first];
			}
			out.coded |= u8::from(levels.nonzero() != 0) << b;
		}
		out
	}
}

/// How many of a row's samples [`Kernels::halves`] works on at once.
const RUN: usize = 32;

/// The unrounded six-tap sums, `b1` (8-4), of a run of samples, in an order of each set's own.
pub type Taps = [i16; RUN];

/// How many runs cover a row of `len` samples, at least one run's.
pub fn runs(len: usize) -> usize {
	len.div_ceil(RUN)
}

/// Where run `n` of a row of `len` samples starts, the last overlapping the one before it.
#[inline(always)]
fn start(n: usize, len: usize) -> usize {
	(RUN * n).min(len - RUN)
}

/// Run `n` of a row of `len` samples.
#[inline(always)]
fn run(row: &[u8], n: usize, len: usize) -> &[u8; RUN] {
	row[start(n, len)..].first_chunk().expect("a run")
}

/// A set's [`Kernels::across`] and [`Kernels::halves`], from its own of a run: `taps` sums six rows of
/// samples, `round` makes samples of sums, and `center` samples of six rows of sums.
///
/// They spell arrays out, as closures that use a feature aren't inlined into `map` and `from_fn`, which
/// don't have it.
macro_rules! halves {
	($(#[$feature:meta])?) => {
		$(#[$feature])?
		pub fn across(row: &[u8], sums: &mut [Taps]) {
			let len = row.len() - 5;
			for (n, sums) in sums.iter_mut().enumerate() {
				let row = &row[start(n, len)..][..RUN + 5];
				*sums = taps([
					run(row, 0, RUN),
					run(&row[1..], 0, RUN),
					run(&row[2..], 0, RUN),
					run(&row[3..], 0, RUN),
					run(&row[4..], 0, RUN),
					run(&row[5..], 0, RUN),
				]);
			}
		}

		$(#[$feature])?
		pub fn halves(rows: [&[u8]; 6], sums: [&[Taps]; 6], [b, h, j]: [&mut [u8]; 3]) {
			let len = b.len();
			let ([r0, r1, r2, r3, r4, r5], [s0, s1, s2, s3, s4, s5]) = (rows, sums);
			for n in 0..runs(len) {
				let to = start(n, len);
				b[to..to + RUN].copy_from_slice(&round(s2[n]));
				let sums = taps([
					run(r0, n, len),
					run(r1, n, len),
					run(r2, n, len),
					run(r3, n, len),
					run(r4, n, len),
					run(r5, n, len),
				]);
				h[to..to + RUN].copy_from_slice(&round(sums));
				j[to..to + RUN].copy_from_slice(&center([&s0[n], &s1[n], &s2[n], &s3[n], &s4[n], &s5[n]]));
			}
		}
	};
}

mod portable {
	use super::{Block, RUN, Strip, Taps, run, runs, start};

	halves!();

	#[inline(always)]
	fn taps(rows: [&[u8; RUN]; 6]) -> Taps {
		std::array::from_fn(|x| {
			let [a, b, c, d, e, f] = rows.map(|row| i16::from(row[x]));
			(a + f) - 5 * (b + e) + 20 * (c + d)
		})
	}

	#[inline(always)]
	fn round(sums: Taps) -> [u8; RUN] {
		sums.map(|v| ((v + 16) >> 5).clamp(0, 255) as u8)
	}

	#[inline(always)]
	fn center(rows: [&Taps; 6]) -> [u8; RUN] {
		std::array::from_fn(|x| {
			let [a, b, c, d, e, f] = rows.map(|row| row[x]);
			let (a, b, c) = (a + f, b + e, c + d);
			// (a - 5b + 20c + 512) >> 10, shifting as soon as each term allows: flooring twice floors once.
			// `a`, `b`, and `c` are within -5100..=21420, so only the saturating sum can pass 16 bits, and the
			// sample then clips either way.
			let v = ((((a - b) >> 2) - b).saturating_add(c) >> 2) + c;
			((v + 32) >> 6).clamp(0, 255) as u8
		})
	}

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
		// Use the proven Rattle implementation for the encoder's portable
		// path. The scalar equations below remain the differential fallback
		// for a footprint the generated contract refuses.
		if let Some(costs) = crate::api::satd16x4(a.as_flattened(), 16, b.as_flattened(), 16) {
			return costs;
		}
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

	pub fn satd16(a: Block<'_>, b: Block<'_>, limit: u32) -> u32 {
		if limit == u32::MAX
			&& let Some(cost) = crate::api::satd16x16(a.data, a.stride, b.data, b.stride)
		{
			return cost;
		}
		let generated_half = |from: usize| {
			let mut total = 0;
			for y in [0, 4] {
				let costs = crate::api::satd16x4(
					a.data.get((from + y) * a.stride..)?,
					a.stride,
					b.data.get((from + y) * b.stride..)?,
					b.stride,
				)?;
				total += costs.into_iter().sum::<u32>();
			}
			Some(total)
		};
		if let Some(upper) = generated_half(0) {
			if upper >= limit {
				return upper;
			}
			if let Some(lower) = generated_half(8) {
				return upper + lower;
			}
		}
		let half = |from: usize| -> u32 {
			[from, from + 4]
				.into_iter()
				.flat_map(|y| satd(&a.strip(y), &b.strip(y)))
				.sum()
		};
		let upper = half(0);
		if upper >= limit { upper } else { upper + half(8) }
	}
}

/// Every function is safe to call from a CPU with AVX2.
#[cfg(target_arch = "x86_64")]
mod avx2 {
	use core::arch::x86_64::*;
	use core::mem::transmute;

	use super::{Block, RUN, Taps, run, runs, start};

	halves!(#[target_feature(enable = "avx2")]);

	/// The sums of the samples of each lane's lower half, then of each one's upper half.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn taps([a, b, c, d, e, f]: [&[u8; RUN]; 6]) -> Taps {
		let pair = |a: &[u8; RUN], b: &[u8; RUN], weight| {
			// SAFETY: both are 32 bytes, of any bits.
			let (a, b) = unsafe { (transmute::<[u8; RUN], __m256i>(*a), transmute::<[u8; RUN], __m256i>(*b)) };
			let weight = _mm256_set1_epi8(weight);
			(
				_mm256_maddubs_epi16(_mm256_unpacklo_epi8(a, b), weight),
				_mm256_maddubs_epi16(_mm256_unpackhi_epi8(a, b), weight),
			)
		};
		let (a, b, c) = (pair(a, f, 1), pair(b, e, -5), pair(c, d, 20));
		let sum = |a, b, c| _mm256_add_epi16(_mm256_add_epi16(a, b), c);
		// SAFETY: both are 64 bytes, of any bits.
		unsafe { transmute([sum(a.0, b.0, c.0), sum(a.1, b.1, c.1)]) }
	}

	#[inline]
	#[target_feature(enable = "avx2")]
	fn round(sums: Taps) -> [u8; RUN] {
		// SAFETY: both are 64 bytes, of any bits.
		let [lower, upper]: [__m256i; 2] = unsafe { transmute(sums) };
		let shift = |v| _mm256_srai_epi16::<5>(_mm256_add_epi16(v, _mm256_set1_epi16(16)));
		// SAFETY: both are 32 bytes, of any bits.
		unsafe { transmute(_mm256_packus_epi16(shift(lower), shift(upper))) }
	}

	/// The portable kernel's steps.
	#[inline]
	#[target_feature(enable = "avx2")]
	fn center([a, b, c, d, e, f]: [&Taps; 6]) -> [u8; RUN] {
		let pair = |a: &Taps, b: &Taps| {
			// SAFETY: both are 64 bytes, of any bits.
			let (a, b) = unsafe { (transmute::<Taps, [__m256i; 2]>(*a), transmute::<Taps, [__m256i; 2]>(*b)) };
			[_mm256_add_epi16(a[0], b[0]), _mm256_add_epi16(a[1], b[1])]
		};
		let (a, b, c) = (pair(a, f), pair(b, e), pair(c, d));
		let half = |a, b, c| {
			let v = _mm256_sub_epi16(_mm256_srai_epi16::<2>(_mm256_sub_epi16(a, b)), b);
			let v = _mm256_add_epi16(_mm256_srai_epi16::<2>(_mm256_adds_epi16(v, c)), c);
			_mm256_srai_epi16::<6>(_mm256_add_epi16(v, _mm256_set1_epi16(32)))
		};
		// SAFETY: both are 32 bytes, of any bits.
		unsafe { transmute(_mm256_packus_epi16(half(a[0], b[0], c[0]), half(a[1], b[1], c[1]))) }
	}

	#[inline]
	#[target_feature(enable = "avx2")]
	fn load(row: &[u8; 16]) -> __m128i {
		let v = u128::from_le_bytes(*row);
		_mm_set_epi64x((v >> 64) as i64, v as i64)
	}

	#[target_feature(enable = "avx2")]
	pub fn sads(a: Block<'_>, b: Block<'_>) -> [u32; 4] {
		let (mut upper, mut sums) = (_mm_setzero_si128(), _mm_setzero_si128());
		for y in 0..16 {
			if y == 8 {
				upper = sums;
			}
			sums = _mm_add_epi64(sums, _mm_sad_epu8(load(a.row(y)), load(b.row(y))));
		}
		let halves = |sums| [_mm_cvtsi128_si32(sums) as u32, _mm_extract_epi32::<2>(sums) as u32];
		let ([a, b], [c, d]) = (halves(upper), halves(_mm_sub_epi64(sums, upper)));
		[a, b, c, d]
	}
}

/// Every function is safe to call from a target with NEON. A register holds half a strip's row.
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon {
	use core::arch::aarch64::*;
	use core::mem::transmute;

	use super::{RUN, Taps, run, runs, start};

	halves!(#[target_feature(enable = "neon")]);

	#[inline]
	#[target_feature(enable = "neon")]
	fn taps([a, b, c, d, e, f]: [&[u8; RUN]; 6]) -> Taps {
		let pair = |a: &[u8; RUN], b: &[u8; RUN]| {
			type Run = [uint8x16_t; 2];
			// SAFETY: both are 32 bytes, of any bits.
			let (a, b) = unsafe { (transmute::<[u8; RUN], Run>(*a), transmute::<[u8; RUN], Run>(*b)) };
			let lower = |a, b| vaddl_u8(vget_low_u8(a), vget_low_u8(b));
			[
				lower(a[0], b[0]),
				vaddl_high_u8(a[0], b[0]),
				lower(a[1], b[1]),
				vaddl_high_u8(a[1], b[1]),
			]
		};
		let (a, b, c) = (pair(a, f), pair(b, e), pair(c, d));
		let sum = |i: usize| vmlsq_n_u16(vmlaq_n_u16(a[i], c[i], 20), b[i], 5);
		// SAFETY: both are 64 bytes, of any bits.
		unsafe { transmute([sum(0), sum(1), sum(2), sum(3)]) }
	}

	#[inline]
	#[target_feature(enable = "neon")]
	fn round(sums: Taps) -> [u8; RUN] {
		// SAFETY: both are 64 bytes, of any bits.
		let sums: [[int16x8_t; 2]; 2] = unsafe { transmute(sums) };
		let half = |[lower, upper]: [int16x8_t; 2]| vqrshrun_high_n_s16::<5>(vqrshrun_n_s16::<5>(lower), upper);
		// SAFETY: both are 32 bytes, of any bits.
		unsafe { transmute([half(sums[0]), half(sums[1])]) }
	}

	/// The portable kernel's steps.
	#[inline]
	#[target_feature(enable = "neon")]
	fn center([a, b, c, d, e, f]: [&Taps; 6]) -> [u8; RUN] {
		let pair = |a: &Taps, b: &Taps| {
			type Run = [int16x8_t; 4];
			// SAFETY: both are 64 bytes, of any bits.
			let (a, b) = unsafe { (transmute::<Taps, Run>(*a), transmute::<Taps, Run>(*b)) };
			[
				vaddq_s16(a[0], b[0]),
				vaddq_s16(a[1], b[1]),
				vaddq_s16(a[2], b[2]),
				vaddq_s16(a[3], b[3]),
			]
		};
		let (a, b, c) = (pair(a, f), pair(b, e), pair(c, d));
		let sum = |i: usize| {
			let v = vsubq_s16(vshrq_n_s16::<2>(vsubq_s16(a[i], b[i])), b[i]);
			vsraq_n_s16::<2>(c[i], vqaddq_s16(v, c[i]))
		};
		let half = |i: usize| vqrshrun_high_n_s16::<6>(vqrshrun_n_s16::<6>(sum(i)), sum(i + 1));
		// SAFETY: both are 32 bytes, of any bits.
		unsafe { transmute([half(0), half(2)]) }
	}
}

#[cfg(test)]
mod test;
