//! Luma 6-tap interpolation kernels (8.4.2.2.1), four ways: scalar Rust written
//! from the spec's equations; portable Rust the compiler vectorizes for any target; `core::arch`
//! AVX2 intrinsics; and AVX2 naked-function assembly. The SSE2 and NEON ones are in `simd`. Chroma's
//! are the first three, and NEON's.
//!
//! Every luma kernel has the same memory contract, which [`super::filter`] states and Verus proves
//! each of this crate's calls through it meets: with `src` at the block's top-left integer
//! sample G, it reads rows -2 to `h + 2` and columns -2 to `w + 2` around the block, and writes
//! `h` rows of `w` bytes from `dst`, `dst_stride` apart, reading them first when it averages. `h` is
//! 1 to 16. Copying's kernels read the block alone.

use super::{Filter, Table};

/// [`Filter`]s as the kernels' const parameters take them.
pub(super) const COPY: usize = Filter::Copy as usize;
pub(super) const H: usize = Filter::H as usize;
pub(super) const V: usize = Filter::V as usize;
pub(super) const HV: usize = Filter::Hv as usize;

/// The [`Table`] of `$luma::<W, FILTER, AVERAGE>`.
macro_rules! table {
	($luma:ident) => {
		table!($luma, 4, 8, 16)
	};
	($luma:ident, $($w:literal),*) => {{
		use crate::decode::mc::kernels::{COPY, H, HV, V};
		[$([
			[$luma::<$w, COPY, false>, $luma::<$w, COPY, true>],
			[$luma::<$w, H, false>, $luma::<$w, H, true>],
			[$luma::<$w, V, false>, $luma::<$w, V, true>],
			[$luma::<$w, HV, false>, $luma::<$w, HV, true>],
		]),*]
	}};
}
pub(super) use table;

/// The averages of each pair of samples, rounded up.
#[inline(always)]
fn average<const W: usize>(a: [u8; W], b: [u8; W]) -> [u8; W] {
	let mut out = [0; W];
	if W <= 8 {
		// The compiler vectorizes only whole registers, so average in a word: the bits either has, less
		// half of those just one has.
		let word = |v: [u8; W]| {
			let mut bytes = [0; 8];
			bytes[..W].copy_from_slice(&v);
			u64::from_le_bytes(bytes)
		};
		let (a, b) = (word(a), word(b));
		let mean = (a | b) - (((a ^ b) & 0xfefe_fefe_fefe_fefe) >> 1);
		out.copy_from_slice(&mean.to_le_bytes()[..W]);
		return out;
	}
	for x in 0..W {
		out[x] = ((u16::from(a[x]) + u16::from(b[x]) + 1) >> 1) as u8;
	}
	out
}

/// The integer samples G of every set but the scalar one.
///
/// # Safety
/// `h` rows of `W` at each pointer.
pub(super) unsafe fn pixels<const W: usize, const AVERAGE: bool>(
	dst: *mut u8,
	dst_stride: usize,
	src: *const u8,
	src_stride: usize,
	h: usize,
) {
	for y in 0..h {
		// SAFETY: the contract covers row `y` of each, and an array of bytes needs no alignment.
		unsafe {
			let dst = dst.add(y * dst_stride).cast::<[u8; W]>();
			let mut row = src.add(y * src_stride).cast::<[u8; W]>().read();
			if AVERAGE {
				row = average(row, dst.read());
			}
			dst.write(row);
		}
	}
}

/// A filter over slices: `(dst, dst_stride, src, origin, src_stride, w, h)`, with `src[origin]` the
/// block's top-left G.
type Slices = fn(&mut [u8], usize, &[u8], usize, usize, usize, usize);

/// An average into a block: `(dst, dst_stride, b, w, h)`, with `b`'s rows 16 apart.
type Average = fn(&mut [u8], usize, &[u8], usize, usize);

/// Runs `filter` over the slices the module's memory contract gives a kernel `W` wide, straight into
/// `dst`, or apart and then into it by `average`, which takes rows 16 apart.
///
/// # Safety
/// The module's memory contract.
unsafe fn over_slices<const W: usize, const FILTER: usize>(
	dst: *mut u8,
	dst_stride: usize,
	src: *const u8,
	src_stride: usize,
	h: usize,
	filter: Slices,
	average: Option<Average>,
) {
	// Copying reads the block alone, and the rest two samples before it and three after.
	let (before, after) = if FILTER == COPY { (0, 0) } else { (2, 3) };
	let origin = before * src_stride + before;
	let len = origin + (h - 1 + after) * src_stride + W + after;
	// SAFETY: the contract covers these, and nothing else borrows `dst`.
	let (dst, src) = unsafe {
		(
			core::slice::from_raw_parts_mut(dst, (h - 1) * dst_stride + W),
			core::slice::from_raw_parts(src.sub(origin), len),
		)
	};
	match average {
		None => filter(dst, dst_stride, src, origin, src_stride, W, h),
		Some(average) => {
			let mut apart = [0; 256];
			filter(&mut apart, 16, src, origin, src_stride, W, h);
			average(dst, dst_stride, &apart, W, h);
		}
	}
}

/// The 6-tap filter (1, -5, 20, 20, -5, 1) at `src[i]`, unrounded: `b1` and `h1` in 8-4 and 8-5.
#[inline(always)]
fn tap6(src: &[u8], at: usize, step: usize) -> i32 {
	let p = |k: usize| i32::from(src[at + k * step - 2 * step]);
	p(0) - 5 * p(1) + 20 * p(2) + 20 * p(3) - 5 * p(4) + p(5)
}

/// `Clip1Y` for 8-bit samples.
#[inline(always)]
fn clip(v: i32) -> u8 {
	v.clamp(0, 255) as u8
}

/// The scalar twins, over slices: `src[origin]` is the block's top-left G.
pub mod scalar {
	use super::{COPY, H, Table, V, clip, over_slices, tap6};
	use crate::decode::mc::{Write, average};

	/// The set's luma kernels.
	pub const LUMA: Table = super::table!(luma);

	/// # Safety
	/// The module's memory contract.
	unsafe fn luma<const W: usize, const FILTER: usize, const AVERAGE: bool>(
		dst: *mut u8,
		dst_stride: usize,
		src: *const u8,
		src_stride: usize,
		h: usize,
	) {
		let filter = match FILTER {
			COPY => copy,
			H => self::h,
			V => v,
			_ => hv,
		};
		let average = AVERAGE.then_some(average as _);
		// SAFETY: the same contract.
		unsafe { over_slices::<W, FILTER>(dst, dst_stride, src, src_stride, h, filter, average) }
	}

	/// The integer samples G.
	fn copy(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			let at = origin + y * src_stride;
			dst[y * dst_stride..y * dst_stride + w].copy_from_slice(&src[at..at + w]);
		}
	}

	/// The horizontal half samples b (8-4, 8-6).
	fn h(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				dst[y * dst_stride + x] = clip((tap6(src, origin + y * src_stride + x, 1) + 16) >> 5);
			}
		}
	}

	/// The vertical half samples h (8-5, 8-7).
	fn v(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				dst[y * dst_stride + x] = clip((tap6(src, origin + y * src_stride + x, src_stride) + 16) >> 5);
			}
		}
	}

	/// The center half samples j, from the unrounded horizontal ones (8-8, 8-9).
	fn hv(dst: &mut [u8], dst_stride: usize, src: &[u8], origin: usize, src_stride: usize, w: usize, h: usize) {
		for y in 0..h {
			for x in 0..w {
				let at = origin + y * src_stride + x;
				let b1 = |row: usize| tap6(src, at + row * src_stride - 2 * src_stride, 1);
				let j1 = b1(0) - 5 * b1(1) + 20 * b1(2) + 20 * b1(3) - 5 * b1(4) + b1(5);
				dst[y * dst_stride + x] = clip((j1 + 512) >> 10);
			}
		}
	}

	/// Chroma's samples (8-266) over `h` rows of `w` from `at` in `src`, displaced by eighths of a
	/// sample.
	#[expect(clippy::too_many_arguments, reason = "a block's geometry")]
	pub fn chroma(
		write: Write,
		dst: &mut [u8],
		stride: usize,
		src: &[u8],
		at: usize,
		src_stride: usize,
		[w, h]: [usize; 2],
		fraction: [u8; 2],
	) {
		let [fx, fy] = fraction.map(i32::from);
		for y in 0..h {
			for x in 0..w {
				let p = |dx: usize, dy: usize| i32::from(src[at + (y + dy) * src_stride + x + dx]);
				let v = (8 - fx) * (8 - fy) * p(0, 0)
					+ fx * (8 - fy) * p(1, 0)
					+ (8 - fx) * fy * p(0, 1)
					+ fx * fy * p(1, 1);
				let v = ((v + 32) >> 6) as u8;
				let dst = &mut dst[y * stride + x];
				*dst = match write {
					Write::Put => v,
					Write::Average => ((u16::from(*dst) + u16::from(v) + 1) >> 1) as u8,
				};
			}
		}
	}
}

/// The portable kernels, over slices as the scalar twins are, for every width: each row's
/// samples are fixed-length arrays, so the compiler drops the bounds checks and vectorizes the
/// taps in 16-bit lanes (32-bit for the center's second pass), with the target's baseline SIMD.
pub mod portable {
	use super::{COPY, H, Table, V, average, over_slices, pixels};
	use crate::decode::mc::Write;

	/// The set's luma kernels.
	pub const LUMA: Table = super::table!(luma);

	/// # Safety
	/// The module's memory contract.
	unsafe fn luma<const W: usize, const FILTER: usize, const AVERAGE: bool>(
		dst: *mut u8,
		dst_stride: usize,
		src: *const u8,
		src_stride: usize,
		h: usize,
	) {
		let filter = match FILTER {
			COPY => {
				// SAFETY: the contract covers more.
				unsafe { pixels::<W, AVERAGE>(dst, dst_stride, src, src_stride, h) };
				return;
			}
			H => h_w::<W>,
			V => v_w::<W>,
			_ => hv_w::<W>,
		};
		let average = AVERAGE.then_some(average_w::<W> as _);
		// SAFETY: the same contract.
		unsafe { over_slices::<W, FILTER>(dst, dst_stride, src, src_stride, h, filter, average) }
	}

	/// The unrounded taps of `W` samples from six rows, `rows[k][x]` the `k`th tap of sample `x`.
	#[inline(always)]
	fn taps<const W: usize>(rows: [&[u8; W]; 6]) -> [i16; W] {
		let mut out = [0; W];
		for (x, out) in out.iter_mut().enumerate() {
			let p = |k: usize| i16::from(rows[k][x]);
			*out = (p(0) + p(5)) - 5 * (p(1) + p(4)) + 20 * (p(2) + p(3));
		}
		out
	}

	/// `Clip1Y((v + 16) >> 5)` of each.
	#[inline(always)]
	fn round<const W: usize>(v: [i16; W], out: &mut [u8; W]) {
		for (o, v) in out.iter_mut().zip(v) {
			*o = ((v + 16) >> 5).clamp(0, 255) as u8;
		}
	}

	/// `W` samples from `at`.
	#[inline(always)]
	fn row<const W: usize>(src: &[u8], at: usize) -> &[u8; W] {
		src[at..at + W].try_into().expect("W samples")
	}

	/// `W` samples from `at`, mutably.
	#[inline(always)]
	fn row_mut<const W: usize>(dst: &mut [u8], at: usize) -> &mut [u8; W] {
		(&mut dst[at..at + W]).try_into().expect("W samples")
	}

	/// The horizontal half samples b (8-4, 8-6).
	fn h_w<const W: usize>(
		dst: &mut [u8],
		dst_stride: usize,
		src: &[u8],
		origin: usize,
		src_stride: usize,
		_w: usize,
		h: usize,
	) {
		for y in 0..h {
			let at = origin + y * src_stride - 2;
			let rows = [0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k));
			round(taps(rows), row_mut::<W>(dst, y * dst_stride));
		}
	}

	/// The vertical half samples h (8-5, 8-7).
	fn v_w<const W: usize>(
		dst: &mut [u8],
		dst_stride: usize,
		src: &[u8],
		origin: usize,
		src_stride: usize,
		_w: usize,
		h: usize,
	) {
		for y in 0..h {
			let at = origin + y * src_stride - 2 * src_stride;
			let rows = [0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k * src_stride));
			round(taps(rows), row_mut::<W>(dst, y * dst_stride));
		}
	}

	/// The center half samples j, from the unrounded horizontal ones (8-8, 8-9).
	fn hv_w<const W: usize>(
		dst: &mut [u8],
		dst_stride: usize,
		src: &[u8],
		origin: usize,
		src_stride: usize,
		_w: usize,
		h: usize,
	) {
		// The unrounded horizontal taps b1 of rows -2 to h + 2, each computed once.
		let mut b1 = [[0i16; W]; 21];
		for (r, b1) in b1.iter_mut().enumerate().take(h + 5) {
			let at = origin + r * src_stride - 2 * src_stride - 2;
			*b1 = taps([0, 1, 2, 3, 4, 5].map(|k| row::<W>(src, at + k)));
		}
		for y in 0..h {
			let out = row_mut::<W>(dst, y * dst_stride);
			let rows: &[[i16; W]; 6] = b1[y..y + 6].try_into().expect("six rows");
			for (x, o) in out.iter_mut().enumerate() {
				let p = |k: usize| i32::from(rows[k][x]);
				let j1 = (p(0) + p(5)) - 5 * (p(1) + p(4)) + 20 * (p(2) + p(3));
				*o = ((j1 + 512) >> 10).clamp(0, 255) as u8;
			}
		}
	}

	/// Averages `h` rows of `W`, rounding up, with `b`'s, 16 apart.
	fn average_w<const W: usize>(dst: &mut [u8], dst_stride: usize, b: &[u8], _w: usize, h: usize) {
		for y in 0..h {
			let out = row_mut::<W>(dst, y * dst_stride);
			*out = average(*out, *row(b, 16 * y));
		}
	}

	/// 8-266 over `h` rows of `W`, from the footprint at `at` in `src`, displaced by `fx` and `fy`
	/// eighths of a sample. Its weights are the products of a horizontal and a vertical pair, so a
	/// pair of 8 and 0 drops out, and otherwise one row's horizontal sums serve the row above too.
	#[inline(always)]
	fn chroma_w<const W: usize, const AVERAGE: bool>(
		dst: &mut [u8],
		stride: usize,
		src: &[u8],
		at: usize,
		src_stride: usize,
		h: usize,
		fraction: [u8; 2],
	) {
		let [fx, fy] = fraction.map(u16::from);
		// In place, as a row built apart and then stored keeps the compiler from vectorizing.
		let write = |out: &mut u8, sample: u16| {
			*out = if AVERAGE {
				((u16::from(*out) + sample + 1) >> 1) as u8
			} else {
				sample as u8
			};
		};
		if fx == 0 || fy == 0 {
			let (f, next) = if fy == 0 { (fx, 1) } else { (fy, src_stride) };
			for y in 0..h {
				let at = at + y * src_stride;
				let out = row_mut::<W>(dst, y * stride);
				let a = row::<W>(src, at);
				if f == 0 {
					for x in 0..W {
						write(&mut out[x], u16::from(a[x]));
					}
					continue;
				}
				let b = row::<W>(src, at + next);
				for x in 0..W {
					write(&mut out[x], ((8 - f) * u16::from(a[x]) + f * u16::from(b[x]) + 4) >> 3);
				}
			}
			return;
		}
		let across = |at: usize| {
			let row = &src[at..at + W + 1];
			let mut sums = [0; W];
			for x in 0..W {
				sums[x] = (8 - fx) * u16::from(row[x]) + fx * u16::from(row[x + 1]);
			}
			sums
		};
		let mut above = across(at);
		for y in 0..h {
			let below = across(at + (y + 1) * src_stride);
			let out = row_mut::<W>(dst, y * stride);
			for x in 0..W {
				write(&mut out[x], ((8 - fy) * above[x] + fy * below[x] + 32) >> 6);
			}
			above = below;
		}
	}

	/// Chroma's samples (8-266) over `h` rows of `w`, 2, 4, or 8, from `at` in `src`, displaced by
	/// eighths of a sample.
	#[expect(clippy::too_many_arguments, reason = "a block's geometry")]
	pub fn chroma(
		write: Write,
		dst: &mut [u8],
		stride: usize,
		src: &[u8],
		at: usize,
		src_stride: usize,
		[w, h]: [usize; 2],
		fraction: [u8; 2],
	) {
		match (w, write) {
			(8, Write::Put) => chroma_w::<8, false>(dst, stride, src, at, src_stride, h, fraction),
			(8, Write::Average) => chroma_w::<8, true>(dst, stride, src, at, src_stride, h, fraction),
			(4, Write::Put) => chroma_w::<4, false>(dst, stride, src, at, src_stride, h, fraction),
			(4, Write::Average) => chroma_w::<4, true>(dst, stride, src, at, src_stride, h, fraction),
			(2, Write::Put) => chroma_w::<2, false>(dst, stride, src, at, src_stride, h, fraction),
			(2, Write::Average) => chroma_w::<2, true>(dst, stride, src, at, src_stride, h, fraction),
			(w, _) => unreachable!("no {w}-wide chroma block"),
		}
	}
}

/// The `core::arch` AVX2 kernels, for `w == 16`, and chroma's.
#[cfg(target_arch = "x86_64")]
pub mod intrinsics {
	use super::pixels;
	use crate::decode::mc::{Luma, Write};
	use core::arch::x86_64::*;

	/// The luma kernels for 16-wide blocks.
	pub const LUMA16: [[Luma; 2]; 4] = [
		[pixels::<16, false>, pixels::<16, true>],
		[h16::<false>, h16::<true>],
		[v16::<false>, v16::<true>],
		[hv16::<false>, hv16::<true>],
	];

	/// Stores 16 samples at `dst`, averaged with those there if `AVERAGE`.
	#[inline(always)]
	unsafe fn store<const AVERAGE: bool>(dst: *mut u8, mut samples: __m128i) {
		// SAFETY: the caller's contract covers 16 bytes at `dst`.
		unsafe {
			if AVERAGE {
				samples = _mm_avg_epu8(samples, _mm_loadu_si128(dst.cast()));
			}
			_mm_storeu_si128(dst.cast(), samples);
		}
	}

	/// The unrounded 6-tap sum over six 16-sample rows, widened to 16 bits.
	#[inline(always)]
	unsafe fn tap6(p: [*const u8; 6]) -> __m256i {
		// SAFETY: the caller's contract covers 16 bytes at each pointer.
		unsafe {
			let load = |p: *const u8| _mm256_cvtepu8_epi16(_mm_loadu_si128(p.cast()));
			let outer = _mm256_add_epi16(load(p[0]), load(p[5]));
			let inner = _mm256_add_epi16(load(p[2]), load(p[3]));
			let mid = _mm256_add_epi16(load(p[1]), load(p[4]));
			let sum = _mm256_add_epi16(outer, _mm256_mullo_epi16(inner, _mm256_set1_epi16(20)));
			_mm256_sub_epi16(sum, _mm256_mullo_epi16(mid, _mm256_set1_epi16(5)))
		}
	}

	/// Rounds 16 words by `(v + 16) >> 5`, clips them to bytes, and stores them.
	#[inline(always)]
	unsafe fn store_half<const AVERAGE: bool>(dst: *mut u8, v: __m256i) {
		// SAFETY: the caller's contract covers 16 bytes at `dst`.
		unsafe {
			let v = _mm256_srai_epi16::<5>(_mm256_add_epi16(v, _mm256_set1_epi16(16)));
			let packed = _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
			store::<AVERAGE>(dst, packed);
		}
	}

	/// 8-266 over `h` rows of `W` samples, 2, 4, or 8, of Cb and of Cr: each from `at` in its half of
	/// `src`, displaced by `fx` and `fy` eighths of a sample, into its half of `dst`.
	///
	/// The weights are the products of a horizontal and a vertical pair, so one row's horizontal sums
	/// serve the row above too.
	#[target_feature(enable = "avx2")]
	#[expect(clippy::too_many_arguments, reason = "a block's geometry")]
	pub fn chroma<const W: usize>(
		write: Write,
		[cb_dst, cr_dst]: [&mut [u8]; 2],
		dst_stride: usize,
		[cb, cr]: [&[u8]; 2],
		at: usize,
		src_stride: usize,
		h: usize,
		[fx, fy]: [u8; 2],
	) {
		// Equal lengths let one bounds check serve both planes.
		let len = cb.len().min(cr.len());
		let (cb, cr) = (&cb[..len], &cr[..len]);
		let len = cb_dst.len().min(cr_dst.len());
		let (cb_dst, cr_dst) = (&mut cb_dst[..len], &mut cr_dst[..len]);
		let load = |row: &[u8]| {
			let mut bytes = [0; 8];
			bytes[..W].copy_from_slice(&row[..W]);
			_mm_cvtsi64_si128(i64::from_le_bytes(bytes))
		};
		let put = |dst: &mut [u8], mut samples: __m128i| {
			if write == Write::Average {
				samples = _mm_avg_epu8(samples, load(dst));
			}
			dst.copy_from_slice(&_mm_cvtsi128_si64(samples).to_le_bytes()[..W]);
		};
		if fx == 0 && fy == 0 {
			for y in 0..h {
				let (to, from) = (y * dst_stride, at + y * src_stride);
				put(&mut cb_dst[to..to + W], load(&cb[from..from + W]));
				put(&mut cr_dst[to..to + W], load(&cr[from..from + W]));
			}
			return;
		}
		let across = _mm256_set1_epi16(i16::from_le_bytes([8 - fx, fx]));
		let (top, bottom) = (_mm256_set1_epi16(i16::from(8 - fy)), _mm256_set1_epi16(i16::from(fy)));
		// Cb's sums in the low half, and Cr's in the high one.
		let sums = |y: usize| {
			let from = at + y * src_stride;
			let (cb, cr) = (&cb[from..from + W + 1], &cr[from..from + W + 1]);
			let half = |row: &[u8]| _mm_unpacklo_epi8(load(&row[..W]), load(&row[1..]));
			_mm256_maddubs_epi16(
				_mm256_inserti128_si256::<1>(_mm256_castsi128_si256(half(cb)), half(cr)),
				across,
			)
		};
		let mut above = sums(0);
		for y in 0..h {
			let below = sums(y + 1);
			let sum = _mm256_add_epi16(_mm256_mullo_epi16(above, top), _mm256_mullo_epi16(below, bottom));
			let v = _mm256_srli_epi16::<6>(_mm256_add_epi16(sum, _mm256_set1_epi16(32)));
			let v = _mm256_packus_epi16(v, v);
			let to = y * dst_stride;
			put(&mut cb_dst[to..to + W], _mm256_castsi256_si128(v));
			put(&mut cr_dst[to..to + W], _mm256_extracti128_si256::<1>(v));
			above = below;
		}
	}

	/// The horizontal half samples b of a 16-wide block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	unsafe fn h16<const AVERAGE: bool>(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			for y in 0..h {
				let s = src.add(y * src_stride);
				let p = [s.sub(2), s.sub(1), s, s.add(1), s.add(2), s.add(3)];
				store_half::<AVERAGE>(dst.add(y * dst_stride), tap6(p));
			}
		}
	}

	/// The vertical half samples h of a 16-wide block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	unsafe fn v16<const AVERAGE: bool>(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			for y in 0..h {
				// Up first: adding first could step past the source's end before stepping back.
				let s = src.sub(2 * src_stride).add(y * src_stride);
				let p = [
					s,
					s.add(src_stride),
					s.add(2 * src_stride),
					s.add(3 * src_stride),
					s.add(4 * src_stride),
					s.add(5 * src_stride),
				];
				store_half::<AVERAGE>(dst.add(y * dst_stride), tap6(p));
			}
		}
	}

	/// The center half samples j of a 16-wide block, sliding a window of six unrounded
	/// horizontal rows down the block.
	///
	/// # Safety
	/// AVX2, and the module's memory contract.
	#[target_feature(enable = "avx2")]
	unsafe fn hv16<const AVERAGE: bool>(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
		// SAFETY: the memory contract.
		unsafe {
			let row = |r: usize| {
				// Up first, as in `v16`: row `h + 4` ends at the footprint's last sample.
				let s = src.sub(2 * src_stride).add(r * src_stride);
				tap6([s.sub(2), s.sub(1), s, s.add(1), s.add(2), s.add(3)])
			};
			// The last slot is filled at the top of each row.
			let mut win = [row(0), row(1), row(2), row(3), row(4), _mm256_setzero_si256()];
			// Word pairs (1, -5), (20, 20), and (-5, 1), for vpmaddwd.
			let c01 = _mm256_set1_epi32(((-5i32) << 16) | 1);
			let c23 = _mm256_set1_epi32((20 << 16) | 20);
			let c45 = _mm256_set1_epi32((1 << 16) | 0xfffb);
			let round = _mm256_set1_epi32(512);
			for y in 0..h {
				win[5] = row(y + 5);
				let pair = |a: __m256i, b: __m256i, c: __m256i| {
					(
						_mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), c),
						_mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), c),
					)
				};
				let (lo0, hi0) = pair(win[0], win[1], c01);
				let (lo1, hi1) = pair(win[2], win[3], c23);
				let (lo2, hi2) = pair(win[4], win[5], c45);
				let lo = _mm256_srai_epi32::<10>(_mm256_add_epi32(
					_mm256_add_epi32(lo0, lo1),
					_mm256_add_epi32(lo2, round),
				));
				let hi = _mm256_srai_epi32::<10>(_mm256_add_epi32(
					_mm256_add_epi32(hi0, hi1),
					_mm256_add_epi32(hi2, round),
				));
				let words = _mm256_packs_epi32(lo, hi);
				let packed = _mm_packus_epi16(_mm256_castsi256_si128(words), _mm256_extracti128_si256::<1>(words));
				store::<AVERAGE>(dst.add(y * dst_stride), packed);
				win = [win[1], win[2], win[3], win[4], win[5], win[5]];
			}
		}
	}
}

/// The hand-written AVX2 kernels, for `w == 16`, in the System V calling convention.
///
/// Naked functions rather than `global_asm!`: Rust mangles their symbols per crate version, so two
/// semver-incompatible copies of this crate link into one binary.
///
/// # Safety
/// Each needs AVX2, the module's memory contract, and `h > 0`: a loop runs its first row before
/// testing the count.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
pub mod asm {
	use super::pixels;
	use crate::decode::mc::Luma;

	/// The luma kernels for 16-wide blocks.
	pub const LUMA16: [[Luma; 2]; 4] = [
		[pixels::<16, false>, pixels::<16, true>],
		[h16::put, h16::average],
		[v16::put, v16::average],
		[hv16::put, hv16::average],
	];

	// rdi = dst, rsi = dst_stride, rdx = src (the block's G), rcx = src_stride, r8 = h > 0.
	// ymm15 = 20 and ymm14 = 5 in each word throughout.
	//
	// The kernels' shared steps, spliced in as text: assembler `.macro`s would collide by name with
	// another copy of this crate's in one assembler input, as under fat LTO.
	macro_rules! constants {
		() => {
			"
		mov eax, 20
		vmovd xmm15, eax
		vpbroadcastw ymm15, xmm15
		mov eax, 5
		vmovd xmm14, eax
		vpbroadcastw ymm14, xmm14"
		};
	}

	// `$out` = the unrounded 6-tap sum of the 16-wide rows at `$p0` to `$p5`, in words:
	// E + J + 20 (G + H) - 5 (F + I). Clobbers ymm8 and ymm9.
	macro_rules! tap6 {
		($out:literal, $p0:literal, $p1:literal, $p2:literal, $p3:literal, $p4:literal, $p5:literal) => {
			concat!(
				"vpmovzxbw ",
				$out,
				", xmmword ptr ",
				$p0,
				"\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p5,
				"\n",
				"vpaddw ",
				$out,
				", ",
				$out,
				", ymm8\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p2,
				"\n",
				"vpmovzxbw ymm9, xmmword ptr ",
				$p3,
				"\n",
				"vpaddw ymm8, ymm8, ymm9\n",
				"vpmullw ymm8, ymm8, ymm15\n",
				"vpaddw ",
				$out,
				", ",
				$out,
				", ymm8\n",
				"vpmovzxbw ymm8, xmmword ptr ",
				$p1,
				"\n",
				"vpmovzxbw ymm9, xmmword ptr ",
				$p4,
				"\n",
				"vpaddw ymm8, ymm8, ymm9\n",
				"vpmullw ymm8, ymm8, ymm14\n",
				"vpsubw ",
				$out,
				", ",
				$out,
				", ymm8",
			)
		};
	}

	// What a pair's `average` runs before storing the 16 bytes of `$samples` at [rdi].
	macro_rules! average {
		($samples:literal) => {
			concat!("vpavgb ", $samples, ", ", $samples, ", xmmword ptr [rdi]")
		};
	}

	// Rounds ymm0 by (v + 16) >> 5, clips it to bytes, and stores 16 at [rdi], after `$average`.
	macro_rules! store_half {
		($average:expr) => {
			concat!(
				"
		vpaddw ymm0, ymm0, ymm13
		vpsraw ymm0, ymm0, 5
		vextracti128 xmm1, ymm0, 1
		vpackuswb xmm0, xmm0, xmm1
		",
				$average,
				"
		vmovdqu xmmword ptr [rdi], xmm0"
			)
		};
	}

	// The pair of kernels `$name::put` and `$name::average`, whose assembly is `$name!` of what runs
	// before each store.
	macro_rules! pair {
		($name:ident, $samples:literal) => {
			mod $name {
				/// # Safety
				/// AVX2, the module's memory contract, and `h > 0`.
				pub unsafe fn put(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
					#[unsafe(naked)]
					unsafe extern "sysv64" fn avx2(_: *mut u8, _: usize, _: *const u8, _: usize, _: usize) {
						$name!("")
					}
					// SAFETY: the caller's contract is the kernel's.
					unsafe { avx2(dst, dst_stride, src, src_stride, h) }
				}

				/// # Safety
				/// AVX2, the module's memory contract, and `h > 0`.
				pub unsafe fn average(dst: *mut u8, dst_stride: usize, src: *const u8, src_stride: usize, h: usize) {
					#[unsafe(naked)]
					unsafe extern "sysv64" fn avx2(_: *mut u8, _: usize, _: *const u8, _: usize, _: usize) {
						$name!(average!($samples))
					}
					// SAFETY: the caller's contract is the kernel's.
					unsafe { avx2(dst, dst_stride, src, src_stride, h) }
				}
			}
		};
	}

	// The horizontal half samples b of a 16-wide block.
	macro_rules! h16 {
		($average:expr) => {
			core::arch::naked_asm!(
				constants!(),
				r#"
		mov eax, 16
		vmovd xmm13, eax
		vpbroadcastw ymm13, xmm13
	2:
		"#,
				tap6!(
					"ymm0", "[rdx-2]", "[rdx-1]", "[rdx]", "[rdx+1]", "[rdx+2]", "[rdx+3]"
				),
				store_half!($average),
				r#"
		add rdx, rcx
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
			)
		};
	}
	pair!(h16, "xmm0");

	// The vertical half samples h of a 16-wide block.
	macro_rules! v16 {
		($average:expr) => {
			core::arch::naked_asm!(
				constants!(),
				r#"
		mov eax, 16
		vmovd xmm13, eax
		vpbroadcastw ymm13, xmm13
		// r9 = row -2, r10 = 3 * stride, r11 = row 2.
		mov r9, rdx
		sub r9, rcx
		sub r9, rcx
		lea r10, [rcx + rcx*2]
	2:
		lea r11, [r9 + rcx*4]
		"#,
				tap6!(
					"ymm0",
					"[r9]",
					"[r9+rcx]",
					"[r9+rcx*2]",
					"[r9+r10]",
					"[r11]",
					"[r11+rcx]"
				),
				store_half!($average),
				r#"
		add r9, rcx
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
			)
		};
	}
	pair!(v16, "xmm0");

	// The center half samples j of a 16-wide block.
	// ymm0 to ymm5 hold the unrounded horizontal sums of rows y - 2 to y + 3.
	macro_rules! hv16 {
		($average:expr) => {
			core::arch::naked_asm!(
				constants!(),
				r#"
		// Word pairs (1, -5), (20, 20), and (-5, 1), and 512 in each dword.
		mov eax, 0xfffb0001
		vmovd xmm13, eax
		vpbroadcastd ymm13, xmm13
		mov eax, 0x00140014
		vmovd xmm12, eax
		vpbroadcastd ymm12, xmm12
		mov eax, 0x0001fffb
		vmovd xmm11, eax
		vpbroadcastd ymm11, xmm11
		mov eax, 512
		vmovd xmm10, eax
		vpbroadcastd ymm10, xmm10
		// r9 walks the rows, from row -2.
		mov r9, rdx
		sub r9, rcx
		sub r9, rcx
		"#,
				tap6!("ymm0", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				"add r9, rcx",
				tap6!("ymm1", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				"add r9, rcx",
				tap6!("ymm2", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				"add r9, rcx",
				tap6!("ymm3", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				"add r9, rcx",
				tap6!("ymm4", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				r#"
		add r9, rcx
	2:
		"#,
				tap6!("ymm5", "[r9-2]", "[r9-1]", "[r9]", "[r9+1]", "[r9+2]", "[r9+3]"),
				r#"
		add r9, rcx
		vpunpcklwd ymm6, ymm0, ymm1
		vpmaddwd ymm6, ymm6, ymm13
		vpunpckhwd ymm7, ymm0, ymm1
		vpmaddwd ymm7, ymm7, ymm13
		vpunpcklwd ymm8, ymm2, ymm3
		vpmaddwd ymm8, ymm8, ymm12
		vpaddd ymm6, ymm6, ymm8
		vpunpckhwd ymm8, ymm2, ymm3
		vpmaddwd ymm8, ymm8, ymm12
		vpaddd ymm7, ymm7, ymm8
		vpunpcklwd ymm8, ymm4, ymm5
		vpmaddwd ymm8, ymm8, ymm11
		vpaddd ymm6, ymm6, ymm8
		vpunpckhwd ymm8, ymm4, ymm5
		vpmaddwd ymm8, ymm8, ymm11
		vpaddd ymm7, ymm7, ymm8
		vpaddd ymm6, ymm6, ymm10
		vpaddd ymm7, ymm7, ymm10
		vpsrad ymm6, ymm6, 10
		vpsrad ymm7, ymm7, 10
		vpackssdw ymm6, ymm6, ymm7
		vextracti128 xmm7, ymm6, 1
		vpackuswb xmm6, xmm6, xmm7
		"#,
				$average,
				r#"
		vmovdqu xmmword ptr [rdi], xmm6
		vmovdqa ymm0, ymm1
		vmovdqa ymm1, ymm2
		vmovdqa ymm2, ymm3
		vmovdqa ymm3, ymm4
		vmovdqa ymm4, ymm5
		add rdi, rsi
		dec r8
		jnz 2b
		vzeroupper
		ret
	"#,
			)
		};
	}
	pair!(hv16, "xmm6");
}
