//! Boundary strengths (8.7.2.1), derived for a whole macroblock at once as masks of its 4x4 blocks.

use crate::decode::picture::Motion;
use crate::decode::state::Mbs;

/// A macroblock's list 0 or list 1 vectors, in raster order.
type Vectors = [[i16; 2]; 16];

/// The blocks along edge 0, by direction, in raster order.
const OUTER: [u16; 2] = [0x1111, 0x000f];

/// What the filter reads of a row of macroblocks. Each field is `width` long, which spares each
/// macroblock their bounds checks.
pub struct Row<'a> {
	/// The index of each macroblock's slice.
	pub slice: &'a [u32],
	/// `QPY`.
	pub qp: &'a [i8],
	transform_8x8: &'a [bool],
	intra: &'a [bool],
	uniform: &'a [bool],
	coded: &'a [u16],
	mv: &'a [[Vectors; 2]],
	refs: &'a [[[u64; 4]; 2]],
}

impl<'a> Row<'a> {
	/// Row `row` of a picture.
	#[inline(always)]
	pub fn new(motion: &'a Motion, mbs: &'a Mbs, row: usize) -> Self {
		let (start, width) = (row * mbs.width, mbs.width);
		Self {
			slice: &mbs.slice[start..][..width],
			qp: &mbs.qp[start..][..width],
			transform_8x8: &mbs.transform_8x8[start..][..width],
			intra: &motion.intra[start..][..width],
			uniform: &mbs.uniform[start..][..width],
			coded: &mbs.coded[start..][..width],
			mv: &motion.mv[start..][..width],
			refs: &motion.refs[start..][..width],
		}
	}
}

/// bS of a macroblock's luma edges, by nibble the edge, the four vertical ones first, and by bit the
/// 4x4 block along it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strengths {
	/// The blocks with a bS of 1, 2, and 3.
	weak: [u32; 3],
	/// The edges with a bS of 4 throughout, as the low bit of their nibbles.
	pub strong: u32,
}

impl Strengths {
	/// The edges to filter, as the low bit of their nibbles.
	#[inline(always)]
	pub fn edges(self) -> u32 {
		let any = self.weak[0] | self.weak[1] | self.weak[2];
		let any = any | any >> 1;
		(any | any >> 2) & 0x1111_1111 | self.strong
	}

	/// Those of the edges chroma has, luma's 0 and 2 in each direction.
	#[inline(always)]
	pub fn chroma(self) -> Self {
		Self {
			weak: self.weak.map(|mask| mask & 0x0f0f_0f0f),
			strong: self.strong,
		}
	}

	/// bS along edge `edge` of the eight.
	#[cfg(test)]
	pub fn edge(self, edge: usize) -> [u8; 4] {
		if self.strong >> (4 * edge) & 1 != 0 {
			return [4; 4];
		}
		self.limits(4 * edge, &[1, 2, 3].map(|bs| u32::from_ne_bytes([bs; 4])))
	}

	/// The byte of `by_strength`, for a bS of 1 to 3, along the edge whose nibble starts at bit `at`, or
	/// 0 for a bS of 0. Each word holds its byte four times.
	#[inline(always)]
	pub fn limits(self, at: usize, by_strength: &[u32; 3]) -> [u8; 4] {
		/// Each bit of a nibble as its own byte's mask.
		const BYTES: [u32; 16] = {
			let mut bytes = [0; 16];
			let mut nibble = 0;
			while nibble < 16 {
				bytes[nibble] = u32::from_le_bytes([
					((nibble & 1) as u8).wrapping_neg(),
					((nibble >> 1 & 1) as u8).wrapping_neg(),
					((nibble >> 2 & 1) as u8).wrapping_neg(),
					((nibble >> 3 & 1) as u8).wrapping_neg(),
				]);
				nibble += 1;
			}
			bytes
		};
		let of = |i: usize| BYTES[(self.weak[i] >> at & 15) as usize] & by_strength[i];
		(of(0) | of(1) | of(2)).to_le_bytes()
	}
}

/// bS of the luma edges of the macroblock in column `col` of the second of `rows`, with its left and
/// top ones filtered where `outer` says.
#[inline(always)]
pub fn strengths([above, current]: [&Row; 2], col: usize, outer: [bool; 2]) -> Strengths {
	// With an 8x8 transform, only luma edges 0 and 2 are filtered (8.7).
	let mut filtered = if current.transform_8x8[col] {
		[0x4444, 0x0f00]
	} else {
		[0xeeee, 0xfff0]
	};
	// Vertical edges' blocks are a nibble apart.
	let edges = |[vertical, horizontal]: [u16; 2]| u32::from(transpose(vertical)) | u32::from(horizontal) << 16;
	let starts = |on: [bool; 2]| u32::from(on[0]) | u32::from(on[1]) << 16;
	if current.intra[col] {
		return Strengths {
			weak: [0, 0, edges(filtered)],
			strong: starts(outer),
		};
	}
	// In the first column any macroblock will do, as its left edge is masked out.
	let left = col.saturating_sub(1);
	let intra = [current.intra[left], above.intra[col]];
	for dir in 0..2 {
		if outer[dir] & !intra[dir] {
			filtered[dir] |= OUTER[dir];
		}
	}
	// Each block's bit where it or the block across its edge is coded.
	let coded = current.coded[col];
	let high = [
		coded | (coded << 1) & !OUTER[0] | (current.coded[left] >> 3) & OUTER[0],
		coded | coded << 4 | above.coded[col] >> 12,
	];
	let (mv, refs) = (&current.mv[col], &current.refs[col]);
	let neighbours = [
		(&current.mv[left], &current.refs[left]),
		(&above.mv[col], &above.refs[col]),
	];
	// Skipped macroblocks mostly move as one with their neighbours, and only a bS of 0 for want of
	// coefficients is left to motion.
	let uniform = current.uniform[col] & current.uniform[left] & above.uniform[col];
	let alike = |(v, r): Moved| (0..2).all(|l| r[l][0] == refs[l][0] && v[l][0] == mv[l][0]);
	let settled = (0..2).all(|dir| filtered[dir] & !high[dir] == 0);
	let low = if settled || uniform && neighbours.into_iter().all(alike) {
		[0; 2]
	} else {
		moved((mv, refs), neighbours)
	};
	Strengths {
		weak: [
			edges(core::array::from_fn(|dir| low[dir] & !high[dir] & filtered[dir])),
			edges(core::array::from_fn(|dir| high[dir] & filtered[dir])),
			0,
		],
		strong: starts(core::array::from_fn(|dir| outer[dir] & intra[dir])),
	}
}

/// Swaps the rows and columns of a 4x4 grid of bits.
fn transpose(mask: u16) -> u16 {
	let swap = (mask ^ mask >> 3) & 0x0a0a;
	let mask = mask ^ swap ^ swap << 3;
	let swap = (mask ^ mask >> 6) & 0x00cc;
	mask ^ swap ^ swap << 6
}

/// A macroblock's vectors and pictures, by list.
type Moved<'a> = (&'a [Vectors; 2], &'a [[u64; 4]; 2]);

/// Each 4x4 block's bit where the block across its left, then its top edge moves differently
/// enough for a bS of 1: it predicts from other pictures, or from another count of them, or by a
/// vector 4 quarter samples apart for the same picture. The neighbours are the macroblocks left and
/// above, and the bits along one that is intra mean nothing.
///
/// Two blocks move alike when their lists agree pairwise, straight or crossed, in both pictures and
/// vectors. An unused list agrees with another by its picture of 0 and its vector of zero. Where both
/// blocks predict from one picture twice, either pairing will do.
fn moved((qv, q): Moved, [(av, a), (bv, b)]: [Moved; 2]) -> [u16; 2] {
	// Each block's bit where the picture across its edge in list `p` isn't its own in list `l`.
	let other =
		|p: usize, l: usize| {
			let differ = |p: u64, q: u64, mask: u16| if p != q { mask } else { 0 };
			let (own, q) = (&q[p], &q[l]);
			// Inside an 8x8 block both sides are the same block, which differs only from its other list.
			let inside: [u16; 4] = core::array::from_fn(|i| differ(own[i], q[i], 1 << (2 * (i % 2) + 8 * (i / 2))));
			let inside = inside[0] | inside[1] | inside[2] | inside[3];
			[
				differ(a[p][1], q[0], 0x0011)
					| differ(own[0], q[1], 0x0044)
					| differ(a[p][3], q[2], 0x1100)
					| differ(own[2], q[3], 0x4400)
					| inside << 1 | inside << 5,
				differ(b[p][2], q[0], 0x0003)
					| differ(b[p][3], q[1], 0x000c)
					| differ(own[0], q[2], 0x0300)
					| differ(own[1], q[3], 0x0c00)
					| inside << 4 | inside << 5,
			]
		};
	// Whether list `p` across the edge, against its own list `l`, differs in picture or vector.
	let apart = |p: usize, l: usize| {
		let pictures = other(p, l);
		let vectors = far([&av[p], &bv[p]], &qv[p], &qv[l]);
		[pictures[0] | vectors[0], pictures[1] | vectors[1]]
	};
	let list0 = apart(0, 0);
	if [q, a, b].iter().all(|refs| refs[1] == [0; 4]) {
		return list0;
	}
	let list1 = apart(1, 1);
	let straight = [list0[0] | list1[0], list0[1] | list1[1]];
	if straight == [0; 2] {
		return straight;
	}
	let crossed = [apart(0, 1), apart(1, 0)];
	core::array::from_fn(|dir| straight[dir] & (crossed[0][dir] | crossed[1][dir]))
}

/// Each block of `q`'s bit where its vector is 4 quarter samples or more, across or down, from that
/// of the block left of it, then above it. Those are `p`'s, or beyond its edge `outer`'s: the
/// macroblocks left and above.
fn far(outer: [&Vectors; 2], p: &Vectors, q: &Vectors) -> [u16; 2] {
	#[cfg(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))]
	// SAFETY: the target has the feature, by the `cfg`.
	unsafe {
		simd::far(outer, p, q)
	}
	#[cfg(not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	)))]
	scalar::far(outer, p, q)
}

/// The rule block by block: the twin the tests hold [`simd`] to, and what a target without vectors
/// runs.
#[cfg(any(
	test,
	not(any(
		all(target_arch = "aarch64", target_feature = "neon"),
		all(target_arch = "x86_64", target_feature = "sse2")
	))
))]
mod scalar {
	use super::Vectors;

	/// [`far`](super::far), a block at a time.
	pub fn far([left, top]: [&Vectors; 2], p: &Vectors, q: &Vectors) -> [u16; 2] {
		let mask = |across: &dyn Fn(usize) -> [i16; 2]| {
			(0..16).fold(0, |mask, k| {
				let apart = |i: usize| across(k)[i].abs_diff(q[k][i]) >= 4;
				mask | u16::from(apart(0) || apart(1)) << k
			})
		};
		[
			mask(&|k| if k % 4 == 0 { left[k + 3] } else { p[k - 1] }),
			mask(&|k| if k < 4 { top[k + 12] } else { p[k - 4] }),
		]
	}
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod simd {
	use super::Vectors;
	use core::arch::x86_64::*;

	/// Row `y`'s four vectors.
	#[inline]
	#[target_feature(enable = "sse2")]
	fn row(v: &Vectors, y: usize) -> __m128i {
		let [[a, b], [c, d], [e, f], [g, h]] = v.as_chunks::<4>().0[y];
		_mm_set_epi16(h, g, f, e, d, c, b, a)
	}

	/// [`far`](super::far) with a byte for each component.
	#[inline]
	#[target_feature(enable = "sse2")]
	pub fn far([left, top]: [&Vectors; 2], p: &Vectors, q: &Vectors) -> [u16; 2] {
		let q = [row(q, 0), row(q, 1), row(q, 2), row(q, 3)];
		let p = [row(p, 0), row(p, 1), row(p, 2), row(p, 3)];
		// Each row a block to the right, after the left macroblock's last.
		let shift = |y: usize| _mm_or_si128(_mm_slli_si128::<4>(p[y]), _mm_srli_si128::<12>(row(left, y)));
		let mask = |p: [__m128i; 4]| {
			// Saturating, first to 16 bits, then to 8, keeps a difference of 4 or more as one.
			let half = |y: usize| {
				let d = _mm_packs_epi16(_mm_subs_epi16(p[y], q[y]), _mm_subs_epi16(p[y + 1], q[y + 1]));
				// -3 to 3 become 0 to 6, and the rest, wrapping, more.
				let over = _mm_subs_epu8(_mm_add_epi8(d, _mm_set1_epi8(3)), _mm_set1_epi8(6));
				_mm_cmpeq_epi16(over, _mm_setzero_si128())
			};
			!(_mm_movemask_epi8(_mm_packs_epi16(half(0), half(2))) as u16)
		};
		[
			mask([shift(0), shift(1), shift(2), shift(3)]),
			mask([row(top, 3), p[0], p[1], p[2]]),
		]
	}
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod simd {
	use super::Vectors;
	use core::arch::aarch64::*;

	/// Row `y`'s four vectors.
	#[inline]
	#[target_feature(enable = "neon")]
	fn row(v: &Vectors, y: usize) -> int16x8_t {
		let half = |at: usize| {
			let ([a, b], [c, d]) = (v[4 * y + at], v[4 * y + at + 1]);
			let word = |v: i16, shift: u32| u64::from(v as u16) << shift;
			vcreate_s16(word(a, 0) | word(b, 16) | word(c, 32) | word(d, 48))
		};
		vcombine_s16(half(0), half(2))
	}

	/// [`far`](super::far) with a byte for each component.
	#[inline]
	#[target_feature(enable = "neon")]
	pub fn far([left, top]: [&Vectors; 2], p: &Vectors, q: &Vectors) -> [u16; 2] {
		let q = [row(q, 0), row(q, 1), row(q, 2), row(q, 3)];
		let p = [row(p, 0), row(p, 1), row(p, 2), row(p, 3)];
		// Each row a block to the right, after the left macroblock's last.
		let shift = |y: usize| vextq_s16::<6>(row(left, y), p[y]);
		let mask = |p: [int16x8_t; 4]| {
			// Saturating keeps a difference of 4 or more as one.
			let half = |y: usize| {
				let apart = |y: usize| vqmovn_u16(vreinterpretq_u16_s16(vabsq_s16(vqsubq_s16(p[y], q[y]))));
				let d = vcombine_u8(apart(y), apart(y + 1));
				let far = vreinterpretq_u16_u8(vcgtq_u8(d, vdupq_n_u8(3)));
				vmovn_u16(vtstq_u16(far, far))
			};
			let bits = vcreate_u8(0x8040_2010_0804_0201);
			let sum = |y: usize| u16::from(vaddv_u8(vand_u8(half(y), bits)));
			sum(0) | sum(2) << 8
		};
		[
			mask([shift(0), shift(1), shift(2), shift(3)]),
			mask([row(top, 3), p[0], p[1], p[2]]),
		]
	}
}

#[cfg(test)]
mod test;
