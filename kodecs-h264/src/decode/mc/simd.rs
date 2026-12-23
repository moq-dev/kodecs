//! Interpolation and weighting eight 16-bit lanes at a time, in SSE2 or NEON, which every x86_64
//! or aarch64 target has. The compiler vectorizes the portable kernels' loops too, but reloads all six
//! rows of taps for each row of output, and rebuilds a horizontal filter's overlapping loads from
//! each other in long chains of shuffles.

#[cfg(target_arch = "aarch64")]
use neon::*;
#[cfg(target_arch = "x86_64")]
use sse2::*;

use super::Table;
use super::kernels::{COPY, H, HV, V, pixels, table};

/// The set's luma kernels.
pub const LUMA: Table = table!(luma);

/// The `W` samples from `at`, the first in the low byte.
#[inline(always)]
fn load<const W: usize>(src: &[u8], at: usize) -> u64 {
	let row: &[u8; W] = src[at..at + W].try_into().expect("W samples");
	let mut bytes = [0; 8];
	bytes[..W].copy_from_slice(row);
	u64::from_le_bytes(bytes)
}

/// Writes the first `W` of `samples` from `at`, averaged with those there if `AVERAGE`.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn store<const W: usize, const AVERAGE: bool>(dst: &mut [u8], at: usize, mut samples: u64) {
	if AVERAGE {
		samples = average(samples, load::<W>(dst, at));
	}
	let row: &mut [u8; W] = (&mut dst[at..at + W]).try_into().expect("W samples");
	row.copy_from_slice(&samples.to_le_bytes()[..W]);
}

/// The unrounded taps 1, -5, 20, 20, -5, 1, within -2550..=10710 for samples.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn taps([p0, p1, p2, p3, p4, p5]: [Lanes; 6]) -> Lanes {
	let inner = sub(shl::<2>(add(p2, p3)), add(p1, p4));
	add(add(p0, p5), mul(inner, splat(5)))
}

/// The horizontal [`taps`] of `W` samples, the first one's first tap at `at`.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn across<const W: usize>(src: &[u8], at: usize) -> Lanes {
	let src = &src[at..at + W + 5];
	let p = |k: usize| widen(load::<W>(src, k));
	taps([p(0), p(1), p(2), p(3), p(4), p(5)])
}

/// A luma kernel `W` wide: a strip of 4 or 8 lanes, or for a 16-wide block two of 8.
///
/// # Safety
/// [`kernels`](super::kernels)' memory contract.
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
unsafe fn luma<const W: usize, const FILTER: usize, const AVERAGE: bool>(
	dst: *mut u8,
	dst_stride: usize,
	src: *const u8,
	src_stride: usize,
	h: usize,
) {
	if FILTER == COPY {
		// SAFETY: the contract covers more.
		unsafe { pixels::<W, AVERAGE>(dst, dst_stride, src, src_stride, h) };
		return;
	}
	let g = 2 * src_stride + 2;
	// SAFETY: the contract covers both, the footprint starting `g` before G, and nothing else borrows
	// `dst`.
	let (dst, src) = unsafe {
		(
			core::slice::from_raw_parts_mut(dst, (h - 1) * dst_stride + W),
			core::slice::from_raw_parts(src.sub(g), (h + 4) * src_stride + W + 5),
		)
	};
	if W == 16 {
		strip::<8, FILTER, AVERAGE>(dst, dst_stride, src, g, src_stride, h);
		strip::<8, FILTER, AVERAGE>(&mut dst[8..], dst_stride, src, g + 8, src_stride, h);
	} else {
		strip::<W, FILTER, AVERAGE>(dst, dst_stride, src, g, src_stride, h);
	}
}

/// A half sample filter over `h` rows of `W` lanes, with `src[g]` the top-left integer sample G.
#[inline]
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn strip<const W: usize, const FILTER: usize, const AVERAGE: bool>(
	dst: &mut [u8],
	dst_stride: usize,
	src: &[u8],
	g: usize,
	src_stride: usize,
	h: usize,
) {
	let rows = 0..h;
	match FILTER {
		// b (8-4, 8-6).
		H => {
			for y in rows {
				let b1 = across::<W>(src, g + y * src_stride - 2);
				store::<W, AVERAGE>(dst, y * dst_stride, samples::<5>(b1));
			}
		}
		// h (8-5, 8-7).
		V => {
			let row = |r: usize| widen(load::<W>(src, g + r * src_stride - 2 * src_stride));
			let mut p = [row(0), row(1), row(2), row(3), row(4), row(5)];
			for y in rows {
				p[5] = row(y + 5);
				store::<W, AVERAGE>(dst, y * dst_stride, samples::<5>(taps(p)));
				p = [p[1], p[2], p[3], p[4], p[5], p[5]];
			}
		}
		// j, from the unrounded b1 (8-8, 8-9).
		HV => {
			let row = |r: usize| across::<W>(src, g + r * src_stride - 2 * src_stride - 2);
			let mut p = [row(0), row(1), row(2), row(3), row(4), row(5)];
			for y in rows {
				p[5] = row(y + 5);
				let (a, b, c) = (add(p[0], p[5]), add(p[1], p[4]), add(p[2], p[3]));
				// (a - 5b + 20c + 512) >> 10, shifting as soon as each term allows: flooring twice
				// floors once. `a`, `b`, and `c` are within -5100..=21420, so only the saturating sum
				// can pass 16 bits, and the sample then clips either way.
				let inner = add_saturating(sub(shr::<2>(sub(a, b)), b), c);
				store::<W, AVERAGE>(dst, y * dst_stride, samples::<6>(add(shr::<2>(inner), c)));
				p = [p[1], p[2], p[3], p[4], p[5], p[5]];
			}
		}
		_ => unreachable!("copying needs no lanes"),
	}
}

/// Two lists' weighted samples (8-220), list 0's in place over `h` rows of `W`, up to 8, from
/// `data[0]`, `stride` apart, and list 1's in `other`, rows 16 apart: weighted by `w`, over 2 to the
/// `log_wd` + 1, plus `offset`.
#[cfg_attr(target_arch = "aarch64", target_feature(enable = "neon"))]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
pub fn weighted<const W: usize>(
	data: &mut [u8],
	stride: usize,
	other: &[u8],
	h: usize,
	[w0, w1]: [i16; 2],
	log_wd: u32,
	offset: i16,
) {
	let (w0, w1, one, offset) = (splat(w0), splat(w1), splat(1), splat(offset));
	let shift = Shift::new(log_wd);
	for y in 0..h {
		let (p, q) = (widen(load::<W>(data, y * stride)), widen(load::<W>(other, 16 * y)));
		let sum = shift.apply(add(mul(p, w0), mul(q, w1)));
		store::<W, false>(data, y * stride, clip(add(shr::<1>(add(sum, one)), offset)));
	}
}

#[cfg(target_arch = "x86_64")]
mod sse2 {
	use core::arch::x86_64::*;

	pub type Lanes = __m128i;

	/// The eight samples of `samples`, the first in its low byte.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn widen(samples: u64) -> Lanes {
		_mm_unpacklo_epi8(_mm_cvtsi64_si128(samples as i64), _mm_setzero_si128())
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn splat(v: i16) -> Lanes {
		_mm_set1_epi16(v)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn add(a: Lanes, b: Lanes) -> Lanes {
		_mm_add_epi16(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn add_saturating(a: Lanes, b: Lanes) -> Lanes {
		_mm_adds_epi16(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn sub(a: Lanes, b: Lanes) -> Lanes {
		_mm_sub_epi16(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn mul(a: Lanes, b: Lanes) -> Lanes {
		_mm_mullo_epi16(a, b)
	}

	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn shl<const N: i32>(v: Lanes) -> Lanes {
		_mm_slli_epi16::<N>(v)
	}

	/// An arithmetic shift right by `N`.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn shr<const N: i32>(v: Lanes) -> Lanes {
		_mm_srai_epi16::<N>(v)
	}

	/// Each lane divided by 2 to the `N`, rounded, and clipped to a sample, laid out as [`widen`]
	/// takes them. Half of the divisor must still fit above each lane.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn samples<const N: i32>(v: Lanes) -> u64 {
		clip(_mm_srai_epi16::<N>(_mm_add_epi16(v, _mm_set1_epi16(1 << (N - 1)))))
	}

	/// Each lane clipped to a sample, laid out as [`widen`] takes them.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn clip(v: Lanes) -> u64 {
		_mm_cvtsi128_si64(_mm_packus_epi16(v, v)) as u64
	}

	/// The averages of eight samples each, rounded up.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn average(a: u64, b: u64) -> u64 {
		_mm_cvtsi128_si64(_mm_avg_epu8(_mm_cvtsi64_si128(a as i64), _mm_cvtsi64_si128(b as i64))) as u64
	}

	/// An arithmetic shift right.
	pub struct Shift(Lanes);

	impl Shift {
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn new(bits: u32) -> Self {
			Self(_mm_cvtsi32_si128(bits as i32))
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn apply(&self, v: Lanes) -> Lanes {
			_mm_sra_epi16(v, self.0)
		}
	}
}

#[cfg(target_arch = "aarch64")]
mod neon {
	use core::arch::aarch64::*;

	pub type Lanes = int16x8_t;

	/// The eight samples of `samples`, the first in its low byte.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn widen(samples: u64) -> Lanes {
		vreinterpretq_s16_u16(vmovl_u8(vcreate_u8(samples)))
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn splat(v: i16) -> Lanes {
		vdupq_n_s16(v)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn add(a: Lanes, b: Lanes) -> Lanes {
		vaddq_s16(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn add_saturating(a: Lanes, b: Lanes) -> Lanes {
		vqaddq_s16(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn sub(a: Lanes, b: Lanes) -> Lanes {
		vsubq_s16(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn mul(a: Lanes, b: Lanes) -> Lanes {
		vmulq_s16(a, b)
	}

	#[inline]
	#[target_feature(enable = "neon")]
	pub fn shl<const N: i32>(v: Lanes) -> Lanes {
		vshlq_n_s16::<N>(v)
	}

	/// An arithmetic shift right by `N`.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn shr<const N: i32>(v: Lanes) -> Lanes {
		vshrq_n_s16::<N>(v)
	}

	/// Each lane divided by 2 to the `N`, rounded, and clipped to a sample, laid out as [`widen`]
	/// takes them.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn samples<const N: i32>(v: Lanes) -> u64 {
		vget_lane_u64::<0>(vreinterpret_u64_u8(vqrshrun_n_s16::<N>(v)))
	}

	/// Each lane clipped to a sample, laid out as [`widen`] takes them.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn clip(v: Lanes) -> u64 {
		vget_lane_u64::<0>(vreinterpret_u64_u8(vqmovun_s16(v)))
	}

	/// The averages of eight samples each, rounded up.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn average(a: u64, b: u64) -> u64 {
		vget_lane_u64::<0>(vreinterpret_u64_u8(vrhadd_u8(vcreate_u8(a), vcreate_u8(b))))
	}

	/// An arithmetic shift right.
	pub struct Shift(Lanes);

	impl Shift {
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn new(bits: u32) -> Self {
			Self(vdupq_n_s16(-(bits as i16)))
		}

		#[inline]
		#[target_feature(enable = "neon")]
		pub fn apply(&self, v: Lanes) -> Lanes {
			vshlq_s16(v, self.0)
		}
	}
}
