//! The deblocking filter (8.7) for progressive 4:2:0 frames.

use super::mc::{PAD, Plane};
use super::picture::Motion;
use super::state::{Mbs, SliceParams};
use super::tables::{ALPHA, BETA, TC0, chroma_qp};
use strength::{Row, Strengths};

mod strength;

/// `[f(0), f(1), ..]`, written out. The compiler drops the bounds checks one check of a whole block
/// covers only where each row's number is a constant, and it looks before it unrolls loops.
macro_rules! each {
	(6, $f:expr) => {
		each!($f, 0 1 2 3 4 5)
	};
	(8, $f:expr) => {
		each!($f, 0 1 2 3 4 5 6 7)
	};
	(16, $f:expr) => {
		each!($f, 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)
	};
	($f:expr, $($k:literal)*) => {
		[$($f($k)),*]
	};
}

/// Filters macroblock row `row` of the picture, once every macroblock it and the row below it
/// predict from is reconstructed.
pub fn row(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], row: usize) {
	let current = Row::new(motion, mbs, row);
	// The first row has none above it, so it stands in for the one its macroblocks don't filter against.
	let above = Row::new(motion, mbs, row.saturating_sub(1));
	for col in 0..mbs.width {
		let params = &slices[current.slice[col] as usize];
		if params.disable != 1 {
			macroblock(planes, params, [&above, &current], [col, row]);
		}
	}
}

/// Filters the left and top edges of the macroblock at `at`, its column and row, and its inner edges
/// (8.7.1), luma first. It is in the second of `rows`.
#[inline(always)]
fn macroblock(planes: &mut [Plane; 3], params: &SliceParams, rows: [&Row; 2], at: [usize; 2]) {
	let [above, current] = rows;
	let [col, row] = at;
	let slice = current.slice[col];
	let left = col.saturating_sub(1);
	// With disable_deblocking_filter_idc 2, edges shared with another slice stay unfiltered.
	let outer = [
		col > 0 && (params.disable != 2 || current.slice[left] == slice),
		row > 0 && (params.disable != 2 || above.slice[col] == slice),
	];
	let strengths = strength::strengths(rows, col, outer);
	if strengths.edges() == 0 {
		return;
	}

	// The QPs across the left, top, and inner edges. An edge that isn't filtered has no use for one.
	let qps = [current.qp[left], above.qp[col], current.qp[col]].map(i32::from);
	let [luma, cb, cr] = planes;
	let stride = luma.stride;
	for_edges::<16>(
		stride,
		at,
		strengths,
		thresholds(qps, params),
		|edge, origin, horizontal| {
			edge.luma(&mut luma.data, origin, stride, horizontal);
		},
	);

	// Cb and Cr share bS and, unless the PPS gives them different QP offsets, all the filter
	// parameters. One call filters both in that case. Their edges are luma's 0 and 2.
	let strengths = strengths.chroma();
	let qpc = |offset: i32| qps.map(|qp| CHROMA_QP[padded(qp + offset)].into());
	let [offset_cb, offset_cr] = params.chroma_qp_offset;
	let stride = cb.stride;
	if offset_cb == offset_cr {
		let thresholds = thresholds(qpc(offset_cb), params);
		for_edges::<8>(stride, at, strengths, thresholds, |edge, origin, horizontal| {
			edge.chroma::<16, 2>([&mut cb.data, &mut cr.data], origin, stride, horizontal);
		});
	} else {
		for (plane, offset) in [(cb, offset_cb), (cr, offset_cr)] {
			one_chroma(plane, at, strengths, thresholds(qpc(offset), params));
		}
	}
}

/// Filters the edges of one of Cb and Cr. Apart, so its constants stay out of the way of the case
/// nearly every stream is.
#[inline(never)]
fn one_chroma(plane: &mut Plane, at: [usize; 2], strengths: Strengths, thresholds: [Thresholds; 3]) {
	let stride = plane.stride;
	for_edges::<8>(stride, at, strengths, thresholds, |edge, origin, horizontal| {
		edge.chroma::<8, 1>([&mut plane.data], origin, stride, horizontal);
	});
}

/// Calls `filter` with each edge to filter in order (8.7.2), where its first q0 sample is in a plane
/// with `N` samples a macroblock and rows `stride` apart, and whether it is horizontal.
/// `thresholds` are those of the left, top, and inner edges.
#[inline(always)]
fn for_edges<const N: usize>(
	stride: usize,
	[col, row]: [usize; 2],
	strengths: Strengths,
	thresholds: [Thresholds; 3],
	mut filter: impl FnMut(Edge, usize, bool),
) {
	let start = (row * N + PAD) * stride + col * N + PAD;
	let mut edges = strengths.edges();
	// No sample passes a threshold of 0.
	for (t, mask) in thresholds.iter().zip([0x0000_0001, 0x0001_0000, 0x1110_1110]) {
		if t.a.alpha == 0 || t.beta == 0 {
			edges &= !mask;
		}
	}
	// Each direction on its own, so its filter's shape is no branch of each edge.
	let [left, top, inner] = &thresholds;
	along(strengths, 0, edges, [left, inner], |edge, i| {
		filter(edge, start + i * N / 4, false);
	});
	along(strengths, 16, edges, [top, inner], |edge, i| {
		filter(edge, start + i * N / 4 * stride, true);
	});
}

/// Calls `filter` with each of `edges` of one direction, whose nibbles start at bit `first`, and its
/// place of the four. `thresholds` are those of the first edge, then of the rest.
#[inline(always)]
fn along(
	strengths: Strengths,
	first: usize,
	edges: u32,
	[outer, inner]: [&Thresholds; 2],
	mut filter: impl FnMut(Edge, usize),
) {
	let mut edges = edges >> first & 0xffff;
	// Only the macroblock's own edge can have a bS of 4.
	if edges & strengths.strong >> first & 1 != 0 {
		filter(Edge::strong(outer), 0);
		edges &= !1;
	}
	while edges != 0 {
		let at = edges.trailing_zeros() as usize;
		edges &= edges - 1;
		let thresholds = if at == 0 { outer } else { inner };
		let limits = strengths.limits(first + at, &thresholds.a.tc);
		filter(Edge::weak(thresholds, limits), at / 4);
	}
}

/// What an edge's indexA gives (Table 8-16, Table 8-17).
#[derive(Clone, Copy)]
struct ByA {
	/// Chroma's clipping limit for the weak filter, tC0 + 1, at a bS of 1 to 3, in every byte. A bS
	/// above 0 can have a tC0 of 0, but its chroma limit is always positive.
	tc: [u32; 3],
	alpha: u8,
}

/// An edge's thresholds (8.7.2.2).
#[derive(Clone, Copy)]
struct Thresholds {
	a: &'static ByA,
	beta: u8,
}

/// The place of a QP and its offset, from -64 to 63 together, in a table of every such sum clipped to
/// 0..=51. Offsets are within 12 of 0 and QPs under 52, so no sum is outside.
#[inline(always)]
fn padded(sum: i32) -> usize {
	debug_assert!((-64..64).contains(&sum), "{sum}");
	(sum + 64) as usize & 127
}

/// The QP or index at place `i` of a table [`padded`] indexes.
const fn clipped(i: usize) -> usize {
	let sum = i.saturating_sub(64);
	if sum > 51 { 51 } else { sum }
}

const BY_A: [ByA; 128] = {
	let mut table = [ByA { tc: [0; 3], alpha: 0 }; 128];
	let mut i = 0;
	while i < table.len() {
		let [a, b, c] = TC0[clipped(i)];
		table[i] = ByA {
			tc: [
				u32::from_ne_bytes([a + 1; 4]),
				u32::from_ne_bytes([b + 1; 4]),
				u32::from_ne_bytes([c + 1; 4]),
			],
			alpha: ALPHA[clipped(i)],
		};
		i += 1;
	}
	table
};

const BY_B: [u8; 128] = {
	let mut table = [0; 128];
	let mut i = 0;
	while i < table.len() {
		table[i] = BETA[clipped(i)];
		i += 1;
	}
	table
};

/// QPC by QPY and its offset (8.5.8).
const CHROMA_QP: [u8; 128] = {
	let mut table = [0; 128];
	let mut i = 0;
	while i < table.len() {
		table[i] = chroma_qp(clipped(i) as i32) as u8;
		i += 1;
	}
	table
};

/// The thresholds of the left, top, and inner edges of a macroblock, from the QPs left of it, above
/// it, and its own.
#[inline(always)]
fn thresholds(qps: [i32; 3], params: &SliceParams) -> [Thresholds; 3] {
	qps.map(|qp| {
		let qp = (qp + qps[2] + 1) >> 1;
		Thresholds {
			a: &BY_A[padded(qp + params.alpha_offset)],
			beta: BY_B[padded(qp + params.beta_offset)],
		}
	})
}

/// One edge's filter inputs (8.7.2.2). Small enough to pass in a register: in memory, its fields
/// would be written apart and stall a vector load of them all.
#[derive(Clone, Copy)]
pub(crate) struct Edge {
	/// Chroma's clipping limit for each quarter of the lines, tC0 + 1 or 0 for a bS of 0, unused where
	/// the bS is 4.
	limits: [u8; 4],
	alpha: u8,
	beta: u8,
	/// Whether the bS is 4, which it is throughout an edge or nowhere: it is a macroblock edge with an
	/// intra macroblock on either side.
	strong: bool,
}

impl Edge {
	/// An edge from its bS and clipped indexA and indexB.
	///
	/// # Panics
	///
	/// When some bS are 4 and others not, which no edge has.
	#[cfg(any(test, feature = "internals"))]
	pub(crate) fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		assert!(bs == [4; 4] || !bs.contains(&4), "an edge's bS of 4 is all of it");
		let thresholds = Thresholds {
			a: &BY_A[padded(index_a as i32)],
			beta: BY_B[padded(index_b as i32)],
		};
		if bs[0] == 4 {
			return Self::strong(&thresholds);
		}
		let limit = |bs: u8| match bs {
			0 => 0,
			bs => thresholds.a.tc[usize::from(bs) - 1] as u8,
		};
		Self::weak(&thresholds, bs.map(limit))
	}

	#[inline(always)]
	fn strong(thresholds: &Thresholds) -> Self {
		Self {
			strong: true,
			..Self::weak(thresholds, [0; 4])
		}
	}

	#[inline(always)]
	fn weak(thresholds: &Thresholds, limits: [u8; 4]) -> Self {
		Self {
			limits,
			alpha: thresholds.a.alpha,
			beta: thresholds.beta,
			strong: false,
		}
	}

	/// Filters the 16 lines of a luma edge whose first q0 sample is `data[origin]`.
	///
	/// # Panics
	///
	/// When any of the lines, 4 samples to each side of the edge, is outside `data`.
	#[inline(always)]
	pub(crate) fn luma(self, data: &mut [u8], origin: usize, stride: usize, horizontal: bool) {
		let stride = narrow(stride);
		if horizontal {
			self.luma_rows(data, origin, stride);
		} else {
			self.luma_columns(data, origin, stride);
		}
	}

	/// [`luma`](Self::luma) across rows.
	#[inline(never)]
	fn luma_rows(self, data: &mut [u8], origin: usize, stride: u32) {
		let stride = stride as usize;
		let data = &mut data[origin - 4 * stride..][..7 * stride + 16];
		let s: [[u8; 16]; 8] = each!(8, |k: usize| *samples(data, k * stride));
		let mut out = s;
		self.lanes::<16, false>(&s, &mut out);
		// p3 and q3 pass through.
		each!(6, |k: usize| *samples_mut(data, (k + 1) * stride) = out[k + 1]);
	}

	/// [`luma`](Self::luma) across columns.
	#[inline(never)]
	fn luma_columns(self, data: &mut [u8], origin: usize, stride: u32) {
		let stride = stride as usize;
		// Four rows apiece leaves the compiler few enough addresses to keep in registers.
		let (top, bottom) = data[origin - 4..][..15 * stride + 8].split_at_mut(8 * stride);
		let ((a, b), (c, d)) = (top.split_at_mut(4 * stride), bottom.split_at_mut(4 * stride));
		let quarters = [a, b, c, d];
		let s = transpose::to_lanes::<16>(
			#[inline(always)]
			|k| u64::from_le_bytes(*samples(quarters[k / 4], k % 4 * stride)),
		);
		let mut out = s;
		self.lanes::<16, false>(&s, &mut out);
		// p3 and q3 go back as they came.
		let lines = transpose::to_lines(&out);
		each!(16, |k: usize| *samples_mut(quarters[k / 4], k % 4 * stride) =
			lines[k].to_le_bytes());
	}

	/// Filters the 8 lines of a chroma edge in each of `planes`, `N` in all, as
	/// [`luma`](Self::luma) does.
	#[inline(always)]
	pub(crate) fn chroma<const N: usize, const PLANES: usize>(
		self,
		planes: [&mut [u8]; PLANES],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		let stride = narrow(stride);
		if horizontal {
			self.chroma_rows::<N, PLANES>(planes, origin, stride);
		} else {
			self.chroma_columns::<N, PLANES>(planes, origin, stride);
		}
	}

	/// [`chroma`](Self::chroma) across rows.
	#[inline(never)]
	fn chroma_rows<const N: usize, const PLANES: usize>(self, planes: [&mut [u8]; PLANES], origin: usize, stride: u32) {
		let stride = stride as usize;
		let planes = planes.map(|data| &mut data[origin - 2 * stride..][..3 * stride + 8]);
		let mut s = [[0; N]; 8];
		for (p, data) in planes.iter().enumerate() {
			each!(|k: usize| s[2 + k][8 * p..8 * p + 8].copy_from_slice(samples::<8>(data, k * stride)), 0 1 2 3);
		}
		let mut out = s;
		self.lanes::<N, true>(&s, &mut out);
		// Only p0 and q0 change.
		for (p, data) in planes.into_iter().enumerate() {
			each!(|k: usize| samples_mut::<8>(data, k * stride).copy_from_slice(&out[2 + k][8 * p..8 * p + 8]), 1 2);
		}
	}

	/// [`chroma`](Self::chroma) across columns. It loads p3 to q3 but uses only p1 to q1.
	#[inline(never)]
	fn chroma_columns<const N: usize, const PLANES: usize>(
		self,
		planes: [&mut [u8]; PLANES],
		origin: usize,
		stride: u32,
	) {
		let stride = stride as usize;
		let planes = planes.map(|data| &mut data[origin - 4..][..7 * stride + 8]);
		let mut s = [[0; N]; 8];
		for (p, data) in planes.iter().enumerate() {
			let lanes = transpose::to_lanes::<8>(
				#[inline(always)]
				|k| u64::from_le_bytes(*samples(data, k * stride)),
			);
			for (s, lanes) in s[2..6].iter_mut().zip(&lanes[2..6]) {
				s[8 * p..8 * p + 8].copy_from_slice(lanes);
			}
		}
		let mut out = s;
		self.lanes::<N, true>(&s, &mut out);
		// Only p0 and q0 change, and interleaving the two avoids a full inverse transpose.
		for (p, data) in planes.into_iter().enumerate() {
			let [p0, q0]: [[u8; 8]; 2] = core::array::from_fn(|i| *out[3 + i][8 * p..].first_chunk().expect("8 lanes"));
			let [top, bottom] = transpose::interleave(p0, q0);
			let pair = |k: usize| ((if k < 4 { top } else { bottom } >> (16 * (k % 4))) as u16).to_le_bytes();
			each!(8, |k: usize| *samples_mut(data, k * stride + 3) = pair(k));
		}
	}

	/// Filters the eight samples p3 to q3 in each lane of `s` into `out`.
	#[inline(always)]
	fn lanes<const N: usize, const CHROMA: bool>(self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		if self.strong {
			self.smooth::<N, CHROMA>(s, out);
		} else {
			self.clip::<N, CHROMA>(s, out);
		}
	}

	/// filterSamplesFlag (8-333) of one line.
	#[inline(always)]
	fn on(self, p1: u8, p0: u8, q0: u8, q1: u8) -> bool {
		(p0.abs_diff(q0) < self.alpha) & (p1.abs_diff(p0) < self.beta) & (q1.abs_diff(q0) < self.beta)
	}

	/// Each lane's chroma clipping limit.
	#[inline(always)]
	fn lane_limits<const N: usize, const CHROMA: bool>(self) -> [u8; N] {
		let twice = |v: [u8; 8]| transpose::interleave(v, v);
		let quarters = u64::from(u32::from_le_bytes(self.limits)).to_le_bytes();
		// Chroma has two lines a quarter, the same in every plane, and luma four.
		let pairs = twice(quarters)[0];
		let halves = if CHROMA { [pairs; 2] } else { twice(pairs.to_le_bytes()) };
		let mut limits = [0; N];
		for (limits, half) in limits.as_chunks_mut::<8>().0.iter_mut().zip(halves) {
			*limits = half.to_le_bytes();
		}
		limits
	}

	/// [`lanes`](Self::lanes) where every bS is under 4 (8-334 to 8-345). Each step stays within a
	/// byte, so a vector register holds all 16 lines of a luma edge.
	#[inline(always)]
	fn clip<const N: usize, const CHROMA: bool>(self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let limits = self.lane_limits::<N, CHROMA>();
		let beta = self.beta;
		let [_, s2, s1, s0, t0, t1, t2, _] = s;
		let [_, _, o1, o0, u0, u1, _, _] = out;
		for k in 0..N {
			let (p2, p1, p0) = (s2[k], s1[k], s0[k]);
			let (q0, q1, q2) = (t0[k], t1[k], t2[k]);
			// A zero limit makes each update an identity.
			let limit = if self.on(p1, p0, q0, q1) { limits[k] } else { 0 };
			let mut tc = limit;
			if !CHROMA {
				let tc0 = limit.saturating_sub(1);
				let (ap, aq) = (p2.abs_diff(p0) < beta, q2.abs_diff(q0) < beta);
				let tp = if ap { tc0 } else { 0 };
				let tq = if aq { tc0 } else { 0 };
				// Adding p1 after clipping a difference is equivalent to
				// clipping the average itself about p1 (likewise for q1).
				let middle = mean(p0, q0);
				o1[k] = u8::midpoint(p2, middle)
					.max(p1.saturating_sub(tp))
					.min(p1.saturating_add(tp));
				u1[k] = u8::midpoint(q2, middle)
					.max(q1.saturating_sub(tq))
					.min(q1.saturating_add(tq));
				tc = if limit != 0 {
					tc0 + u8::from(ap) + u8::from(aq)
				} else {
					0
				};
			}
			// Before clipping, delta is (4 * (q0 - p0) + (p1 - q1) + 4) >> 3. Halving q0 - p0 apart,
			// its odd bit carried into p1 - q1's mean, gives delta + BIAS in bytes. Sums past 255 are
			// deltas past 94, which `tc` clips anyway.
			const BIAS: u8 = 128 + 33;
			let outer = mean(mean(p1, !q1), 3);
			let delta = mean(!p0, q0).saturating_add(mean(outer, (p0 ^ q0) & 1));
			let up = delta.saturating_sub(BIAS).min(tc);
			let down = BIAS.saturating_sub(delta).min(tc);
			o0[k] = p0.saturating_add(up).saturating_sub(down);
			u0[k] = q0.saturating_sub(up).saturating_add(down);
		}
	}

	/// [`lanes`](Self::lanes) where every bS is 4 (8-346 to 8-360).
	#[inline(always)]
	fn smooth<const N: usize, const CHROMA: bool>(self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let (alpha, beta) = (i16::from(self.alpha), i16::from(self.beta));
		let near_bound = (alpha >> 2) + 2;
		let [s3, s2, s1, s0, t0, t1, t2, t3] = s;
		let [_, o2, o1, o0, u0, u1, u2, _] = out;
		for k in 0..N {
			let (p3, p2, p1, p0) = (i16::from(s3[k]), i16::from(s2[k]), i16::from(s1[k]), i16::from(s0[k]));
			let (q0, q1, q2, q3) = (i16::from(t0[k]), i16::from(t1[k]), i16::from(t2[k]), i16::from(t3[k]));
			let filter = self.on(s1[k], s0[k], t0[k], t1[k]);
			let near = (p0 - q0).abs() < near_bound;
			let sp = !CHROMA & ((p2 - p0).abs() < beta) & near;
			let sq = !CHROMA & ((q2 - q0).abs() < beta) & near;
			// Keep both candidate averages branchless so LLVM can vectorize across the edge.
			let pick = |set, new: i16, old| std::hint::select_unpredictable(set, new, old) as u8;
			// Keep chroma in byte lanes. Rounding the inner mean down and the
			// outer one up (via complements) gives the same result even if a+c
			// is odd. Luma already needs wider sums for the longer filter.
			let smooth = |a: u8, b: u8, c: u8| {
				if CHROMA {
					i16::from(!u8::midpoint(!b, !u8::midpoint(a, c)))
				} else {
					(2 * i16::from(b) + i16::from(a) + i16::from(c) + 2) >> 2
				}
			};
			let middle = p1 + p0 + q0 + q1;
			let p_sum = p2 + p1 + p0 + q0;
			let q_sum = p0 + q0 + q1 + q2;
			let p0f = std::hint::select_unpredictable(sp, (p_sum + middle + 4) >> 3, smooth(s0[k], s1[k], t1[k]));
			let q0f = std::hint::select_unpredictable(sq, (q_sum + middle + 4) >> 3, smooth(t0[k], t1[k], s1[k]));
			o0[k] = pick(filter, p0f, p0);
			u0[k] = pick(filter, q0f, q0);
			if !CHROMA {
				o1[k] = pick(filter & sp, (p_sum + 2) >> 2, p1);
				o2[k] = pick(filter & sp, (2 * (p3 + p2) + p_sum + 4) >> 3, p2);
				u1[k] = pick(filter & sq, (q_sum + 2) >> 2, q1);
				u2[k] = pick(filter & sq, (2 * (q3 + q2) + q_sum + 4) >> 3, q2);
			}
		}
	}
}

/// A stride no arithmetic on a block's few rows can overflow with, which the compiler needs to know to
/// drop their bounds checks. No plane's comes near it.
#[inline(always)]
fn narrow(stride: usize) -> u32 {
	u32::try_from(stride).expect("a stride under 2^32")
}

/// The `N` samples from `at` on.
#[inline(always)]
fn samples<const N: usize>(data: &[u8], at: usize) -> &[u8; N] {
	data[at..at + N].first_chunk().expect("N samples")
}

/// [`samples`] to write.
#[inline(always)]
fn samples_mut<const N: usize>(data: &mut [u8], at: usize) -> &mut [u8; N] {
	data[at..at + N].first_chunk_mut().expect("N samples")
}

/// The mean of two samples, rounded up.
#[inline(always)]
fn mean(a: u8, b: u8) -> u8 {
	((u16::from(a) + u16::from(b) + 1) >> 1) as u8
}

/// Lines of 8 samples, one per lane, to and from the lanes' samples by position across the edge:
/// a byte transpose, in NEON or SSE2 where the target has it (every aarch64 and x86_64 target),
/// which the compiler cannot find on its own.
mod transpose {
	/// `lanes[i][k]` is byte `i` of `line(k)`, its bytes little-endian. It asks for each line once, in
	/// order and by a constant: taking an array of them would spill it, and stall reloading pairs of its
	/// lines.
	#[inline(always)]
	pub fn to_lanes<const N: usize>(line: impl FnMut(usize) -> u64) -> [[u8; N]; 8] {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		if N == 16 {
			// SAFETY: the target has the feature, by the `cfg` above.
			let cols = unsafe { simd::sixteen(line) };
			return core::array::from_fn(|i| *cols[i].first_chunk().expect("16 lanes"));
		} else if N == 8 {
			// SAFETY: as above.
			let cols = unsafe { simd::eight(line) };
			return core::array::from_fn(|i| *cols[i].to_le_bytes().first_chunk().expect("8 lanes"));
		}
		let lines: [u64; N] = core::array::from_fn(line);
		core::array::from_fn(|i| core::array::from_fn(|k| lines[k].to_le_bytes()[i]))
	}

	/// The inverse of [`to_lanes`].
	#[inline(always)]
	pub fn to_lines<const N: usize>(lanes: &[[u8; N]; 8]) -> [u64; N] {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		if N == 16 {
			let cols: [[u8; 16]; 8] = core::array::from_fn(|i| *lanes[i].first_chunk().expect("16 lanes"));
			// SAFETY: as above.
			let lines = unsafe { simd::sixteen_back(&cols) };
			return *lines.first_chunk().expect("N lines");
		}
		core::array::from_fn(|k| u64::from_le_bytes(core::array::from_fn(|i| lanes[i][k])))
	}

	/// Eight lanes of `a`, each followed by `b`'s, the first in the first word's low byte.
	#[inline(always)]
	pub fn interleave(a: [u8; 8], b: [u8; 8]) -> [u64; 2] {
		#[cfg(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		))]
		// SAFETY: the target has the feature, by the `cfg`.
		unsafe {
			simd::interleave(u64::from_le_bytes(a), u64::from_le_bytes(b))
		}
		#[cfg(not(any(
			all(target_arch = "aarch64", target_feature = "neon"),
			all(target_arch = "x86_64", target_feature = "sse2")
		)))]
		core::array::from_fn(|half| {
			u64::from_le_bytes(core::array::from_fn(
				|i| if i % 2 == 0 { a } else { b }[4 * half + i / 2],
			))
		})
	}

	#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
	mod simd {
		use core::arch::aarch64::*;

		/// Transposes eight rows of 8 bytes, in each 64-bit half of `r` independently.
		#[inline]
		#[target_feature(enable = "neon")]
		fn transpose(r: [uint8x16_t; 8]) -> [uint8x16_t; 8] {
			let b = [
				vtrnq_u8(r[0], r[1]),
				vtrnq_u8(r[2], r[3]),
				vtrnq_u8(r[4], r[5]),
				vtrnq_u8(r[6], r[7]),
			];
			let h = |v: uint8x16_t| vreinterpretq_u16_u8(v);
			let w = [
				vtrnq_u16(h(b[0].0), h(b[1].0)),
				vtrnq_u16(h(b[0].1), h(b[1].1)),
				vtrnq_u16(h(b[2].0), h(b[3].0)),
				vtrnq_u16(h(b[2].1), h(b[3].1)),
			];
			let d = |v: uint16x8_t| vreinterpretq_u32_u16(v);
			let c = [
				vtrnq_u32(d(w[0].0), d(w[2].0)),
				vtrnq_u32(d(w[1].0), d(w[3].0)),
				vtrnq_u32(d(w[0].1), d(w[2].1)),
				vtrnq_u32(d(w[1].1), d(w[3].1)),
			];
			let u = |v: uint32x4_t| vreinterpretq_u8_u32(v);
			[
				u(c[0].0),
				u(c[1].0),
				u(c[2].0),
				u(c[3].0),
				u(c[0].1),
				u(c[1].1),
				u(c[2].1),
				u(c[3].1),
			]
		}

		#[inline]
		#[target_feature(enable = "neon")]
		fn halves(v: uint8x16_t) -> [u64; 2] {
			let v = vreinterpretq_u64_u8(v);
			[vgetq_lane_u64::<0>(v), vgetq_lane_u64::<1>(v)]
		}

		#[inline]
		#[target_feature(enable = "neon")]
		fn join(lo: u64, hi: u64) -> uint8x16_t {
			vcombine_u8(vcreate_u8(lo), vcreate_u8(hi))
		}

		#[inline]
		#[target_feature(enable = "neon")]
		pub fn interleave(a: u64, b: u64) -> [u64; 2] {
			halves(vzip1q_u8(join(a, 0), join(b, 0)))
		}

		/// Sixteen lines to eight columns of 16.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn sixteen(mut line: impl FnMut(usize) -> u64) -> [[u8; 16]; 8] {
			let top: [uint8x8_t; 8] = each!(8, |k| vcreate_u8(line(k)));
			let cols = transpose(each!(8, |k: usize| vcombine_u8(top[k], vcreate_u8(line(k + 8)))));
			cols.map(|c| {
				let [lo, hi] = halves(c);
				let mut out = [0u8; 16];
				out[..8].copy_from_slice(&lo.to_le_bytes());
				out[8..].copy_from_slice(&hi.to_le_bytes());
				out
			})
		}

		/// Eight columns of 16 back to sixteen lines.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn sixteen_back(cols: &[[u8; 16]; 8]) -> [u64; 16] {
			let half = |c: &[u8; 16], h: usize| u64::from_le_bytes(c[8 * h..8 * h + 8].try_into().expect("8 bytes"));
			let rows = transpose(core::array::from_fn(|i| join(half(&cols[i], 0), half(&cols[i], 1))));
			let rows = rows.map(|r| halves(r));
			core::array::from_fn(|k| rows[k % 8][k / 8])
		}

		/// Eight lines of 8 to eight columns of 8.
		#[inline]
		#[target_feature(enable = "neon")]
		pub fn eight(mut line: impl FnMut(usize) -> u64) -> [u64; 8] {
			transpose(each!(8, |k: usize| join(line(k), 0))).map(|c| halves(c)[0])
		}
	}

	#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
	mod simd {
		use core::arch::x86_64::*;

		/// Transposes eight rows of 8 bytes, held in the low halves of `r`, into eight columns, two a
		/// register; `hi` takes the rows from the high halves instead.
		#[inline]
		#[target_feature(enable = "sse2")]
		fn transpose(r: [__m128i; 8], hi: bool) -> [__m128i; 4] {
			let bytes = |a, b| {
				if hi {
					_mm_unpackhi_epi8(a, b)
				} else {
					_mm_unpacklo_epi8(a, b)
				}
			};
			// Each row's byte pairs interleaved with the next row's.
			let b = [
				bytes(r[0], r[1]),
				bytes(r[2], r[3]),
				bytes(r[4], r[5]),
				bytes(r[6], r[7]),
			];
			let w = [
				_mm_unpacklo_epi16(b[0], b[1]),
				_mm_unpackhi_epi16(b[0], b[1]),
				_mm_unpacklo_epi16(b[2], b[3]),
				_mm_unpackhi_epi16(b[2], b[3]),
			];
			[
				_mm_unpacklo_epi32(w[0], w[2]),
				_mm_unpackhi_epi32(w[0], w[2]),
				_mm_unpacklo_epi32(w[1], w[3]),
				_mm_unpackhi_epi32(w[1], w[3]),
			]
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		fn halves(v: __m128i) -> [u64; 2] {
			[
				_mm_cvtsi128_si64(v) as u64,
				_mm_cvtsi128_si64(_mm_unpackhi_epi64(v, v)) as u64,
			]
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		fn join(lo: u64, hi: u64) -> __m128i {
			_mm_set_epi64x(hi as i64, lo as i64)
		}

		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn interleave(a: u64, b: u64) -> [u64; 2] {
			halves(_mm_unpacklo_epi8(join(a, 0), join(b, 0)))
		}

		/// Sixteen lines to eight columns of 16.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn sixteen(mut line: impl FnMut(usize) -> u64) -> [[u8; 16]; 8] {
			let top = transpose(each!(8, |k: usize| join(line(k), 0)), false);
			let bottom = transpose(each!(8, |k: usize| join(line(k + 8), 0)), false);
			core::array::from_fn(|i| {
				let (top, bottom) = (top[i / 2], bottom[i / 2]);
				let column = if i % 2 == 0 {
					_mm_unpacklo_epi64(top, bottom)
				} else {
					_mm_unpackhi_epi64(top, bottom)
				};
				let [lo, hi] = halves(column);
				(u128::from(lo) | u128::from(hi) << 64).to_le_bytes()
			})
		}

		/// Eight columns of 16 back to sixteen lines.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn sixteen_back(cols: &[[u8; 16]; 8]) -> [u64; 16] {
			let half = |c: &[u8; 16], h: usize| u64::from_le_bytes(c[8 * h..8 * h + 8].try_into().expect("8 bytes"));
			let regs: [__m128i; 8] = core::array::from_fn(|i| join(half(&cols[i], 0), half(&cols[i], 1)));
			let (top, bottom) = (transpose(regs, false), transpose(regs, true));
			let mut lines = [0; 16];
			for i in 0..4 {
				[lines[2 * i], lines[2 * i + 1]] = halves(top[i]);
				[lines[2 * i + 8], lines[2 * i + 9]] = halves(bottom[i]);
			}
			lines
		}

		/// Eight lines of 8 to eight columns of 8.
		#[inline]
		#[target_feature(enable = "sse2")]
		pub fn eight(mut line: impl FnMut(usize) -> u64) -> [u64; 8] {
			let pairs = transpose(each!(8, |k: usize| join(line(k), 0)), false);
			let mut columns = [0; 8];
			for i in 0..4 {
				[columns[2 * i], columns[2 * i + 1]] = halves(pairs[i]);
			}
			columns
		}
	}
}

/// Filters one line of samples across an edge, p3 to p0 then q0 to q3 (8.7.2), with
/// `index_a` and `index_b` already clipped to 0..=51, or `None` when filterSamplesFlag leaves
/// it as it is. A chroma line reads only p1 to q1.
#[cfg(test)]
fn filter_line(line: [u8; 8], bs: u8, index_a: usize, index_b: usize, chroma: bool) -> Option<[u8; 8]> {
	let s = line.map(i32::from);
	let [p3, p2, p1, p0, q0, q1, q2, q3] = s;
	let alpha = i32::from(ALPHA[index_a]);
	let beta = i32::from(BETA[index_b]);
	if bs == 0 || (p0 - q0).abs() >= alpha || (p1 - p0).abs() >= beta || (q1 - q0).abs() >= beta {
		return None;
	}
	let ap = (p2 - p0).abs();
	let aq = (q2 - q0).abs();
	let mut out = s;
	if bs < 4 {
		let tc0 = i32::from(TC0[index_a][bs as usize - 1]);
		let tc = if chroma {
			tc0 + 1
		} else {
			tc0 + i32::from(ap < beta) + i32::from(aq < beta)
		};
		let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
		out[3] = (p0 + delta).clamp(0, 255);
		out[4] = (q0 - delta).clamp(0, 255);
		if !chroma && ap < beta {
			out[2] = p1 + ((p2 + ((p0 + q0 + 1) >> 1) - (p1 << 1)) >> 1).clamp(-tc0, tc0);
		}
		if !chroma && aq < beta {
			out[5] = q1 + ((q2 + ((p0 + q0 + 1) >> 1) - (q1 << 1)) >> 1).clamp(-tc0, tc0);
		}
	} else {
		let strong = (p0 - q0).abs() < (alpha >> 2) + 2;
		if !chroma && ap < beta && strong {
			out[3] = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
			out[2] = (p2 + p1 + p0 + q0 + 2) >> 2;
			out[1] = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
		} else {
			out[3] = (2 * p1 + p0 + q1 + 2) >> 2;
		}
		if !chroma && aq < beta && strong {
			out[4] = (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3;
			out[5] = (p0 + q0 + q1 + q2 + 2) >> 2;
			out[6] = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
		} else {
			out[4] = (2 * q1 + q0 + p1 + 2) >> 2;
		}
	}
	Some(out.map(|v| v as u8))
}

#[cfg(test)]
mod test;
