//! Boundary strengths (8.7.2.1), derived for a whole macroblock at once as masks of its 4x4 blocks.

use crate::decode::picture::Motion;
use crate::decode::state::Mbs;

/// A macroblock's list 0 or list 1 vectors, in raster order.
type Vectors = [[i16; 2]; 16];

/// The blocks along edge 0, by direction, in raster order.
const OUTER: [u16; 2] = [0x1111, 0x000f];

/// bS of a macroblock's luma edges, by nibble the edge, the four vertical ones first, and by bit the
/// 4x4 block along it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Strengths {
	/// Bit 0 of each bS under 4.
	low: u32,
	/// Bit 1.
	high: u32,
	/// The edges with a bS of 4 throughout, as the low bit of their nibbles.
	strong: u32,
}

impl Strengths {
	/// The edges to filter, as the low bit of their nibbles.
	pub fn edges(self) -> u32 {
		let any = self.low | self.high;
		let any = any | any >> 1;
		(any | any >> 2) & 0x1111_1111 | self.strong
	}

	/// bS along edge `edge` of the eight.
	pub fn edge(self, edge: usize) -> [u8; 4] {
		let nibble = |mask: u32| mask >> (4 * edge) & 15;
		if nibble(self.strong) != 0 {
			return [4; 4];
		}
		// Each bit to its own byte.
		let spread = |mask: u32| (nibble(mask) * 0x0020_4081) & 0x0101_0101;
		(spread(self.low) + 2 * spread(self.high)).to_le_bytes()
	}
}

/// bS of macroblock `addr`'s luma edges, with its left and top ones filtered where `outer` says.
pub fn strengths(motion: &Motion, mbs: &Mbs, addr: usize, outer: [bool; 2]) -> Strengths {
	// With an 8x8 transform, only luma edges 0 and 2 are filtered (8.7).
	let mut filtered = if mbs.transform_8x8[addr] {
		[0x4444, 0x0f00]
	} else {
		[0xeeee, 0xfff0]
	};
	// Vertical edges' blocks are a nibble apart.
	let edges = |[vertical, horizontal]: [u16; 2]| u32::from(transpose(vertical)) | u32::from(horizontal) << 16;
	let starts = |on: [bool; 2]| u32::from(on[0]) | u32::from(on[1]) << 16;
	if motion.intra[addr] {
		return Strengths {
			low: edges(filtered),
			high: edges(filtered),
			strong: starts(outer),
		};
	}
	// Without a neighbour to filter against, any macroblock will do, as its edge is masked out.
	let neighbours = [
		if outer[0] { addr - 1 } else { addr },
		if outer[1] { addr - mbs.width } else { addr },
	];
	let strong = core::array::from_fn(|dir| outer[dir] && motion.intra[neighbours[dir]]);
	for dir in 0..2 {
		if outer[dir] && !strong[dir] {
			filtered[dir] |= OUTER[dir];
		}
	}
	// Each block's bit where it or the block across its edge is coded.
	let coded = mbs.coded[addr];
	let high = [
		coded | (coded << 1) & !OUTER[0] | (mbs.coded[neighbours[0]] >> 3) & OUTER[0],
		coded | coded << 4 | mbs.coded[neighbours[1]] >> 12,
	];
	// Skipped macroblocks mostly move as one with their neighbours.
	let alike = |n: usize| {
		mbs.uniform[n]
			&& (0..2)
				.all(|l| motion.refs[n][l][0] == motion.refs[addr][l][0] && motion.mv[n][l][0] == motion.mv[addr][l][0])
	};
	let low = if mbs.uniform[addr] && neighbours.into_iter().all(alike) {
		[0; 2]
	} else {
		moved(motion, addr, neighbours)
	};
	Strengths {
		low: edges(core::array::from_fn(|dir| low[dir] & !high[dir] & filtered[dir])),
		high: edges(core::array::from_fn(|dir| high[dir] & filtered[dir])),
		strong: starts(strong),
	}
}

/// Swaps the rows and columns of a 4x4 grid of bits.
fn transpose(mask: u16) -> u16 {
	let swap = (mask ^ mask >> 3) & 0x0a0a;
	let mask = mask ^ swap ^ swap << 3;
	let swap = (mask ^ mask >> 6) & 0x00cc;
	mask ^ swap ^ swap << 6
}

/// Each 4x4 block's bit where the block across its left, then its top edge moves differently
/// enough for a bS of 1: it predicts from other pictures, or from another count of them, or by a
/// vector 4 quarter samples apart for the same picture. `neighbours` are the macroblocks left and
/// above, and the bits along one that is intra mean nothing.
///
/// Two blocks move alike when their lists agree pairwise, straight or crossed, in both pictures and
/// vectors. An unused list agrees with another by its picture of 0 and its vector of zero. Where both
/// blocks predict from one picture twice, either pairing will do.
fn moved(motion: &Motion, addr: usize, neighbours: [usize; 2]) -> [u16; 2] {
	let [left, top] = neighbours;
	let (q, a, b) = (&motion.refs[addr], &motion.refs[left], &motion.refs[top]);
	let (qv, av, bv) = (&motion.mv[addr], &motion.mv[left], &motion.mv[top]);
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
