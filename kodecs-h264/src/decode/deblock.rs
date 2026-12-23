//! The deblocking filter (8.7) for progressive 4:2:0 frames.

use super::mc::{PAD, Plane};
use super::picture::Motion;
use super::state::{Mbs, SliceParams};
use super::tables::{ALPHA, BETA, TC0, chroma_qp};

/// Filters macroblock row `row` of the picture, once every macroblock it and the row below it
/// predict from is reconstructed.
pub fn row(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], row: usize) {
	for col in 0..mbs.width {
		macroblock(planes, motion, mbs, slices, row * mbs.width + col);
	}
}

/// Filters one macroblock's left and top edges and its inner edges (8.7.1), luma first.
fn macroblock(planes: &mut [Plane; 3], motion: &Motion, mbs: &Mbs, slices: &[SliceParams], addr: usize) {
	let params = &slices[mbs.slice[addr] as usize];
	if params.disable == 1 {
		return;
	}
	let (col, row) = (addr % mbs.width, addr / mbs.width);
	// With disable_deblocking_filter_idc 2, edges shared with another slice stay unfiltered.
	let left = col > 0 && (params.disable != 2 || mbs.slice[addr - 1] == mbs.slice[addr]);
	let top = row > 0 && (params.disable != 2 || mbs.slice[addr - mbs.width] == mbs.slice[addr]);

	let bs = strengths(motion, mbs, addr, [left, top]);
	if bs == [[[0; 4]; 4]; 2] {
		return;
	}

	let qp = i32::from(mbs.qp[addr]);
	let qp_left = if left { i32::from(mbs.qp[addr - 1]) } else { 0 };
	let qp_top = if top { i32::from(mbs.qp[addr - mbs.width]) } else { 0 };
	let [luma, cb, cr] = planes;
	let qps = [qp, qp_left, qp_top];
	for_edges::<16>(luma.stride, [col, row], &bs, qps, params, |edge, origin, horizontal| {
		edge.luma(&mut luma.data, origin, luma.stride, horizontal);
	});

	// Cb and Cr share bS and, unless the PPS gives them different QP offsets, all the filter
	// parameters. One call filters both in that case.
	let qpc = |offset: i32| qps.map(|qp| chroma_qp((qp + offset).clamp(0, 51)));
	let [offset_cb, offset_cr] = params.chroma_qp_offset;
	let stride = cb.stride;
	if offset_cb == offset_cr {
		let qps = qpc(offset_cb);
		for_edges::<8>(stride, [col, row], &bs, qps, params, |edge, origin, horizontal| {
			edge.chroma::<16, 2>([&mut cb.data, &mut cr.data], origin, stride, horizontal);
		});
	} else {
		for (plane, offset) in [(cb, offset_cb), (cr, offset_cr)] {
			for_edges::<8>(
				stride,
				[col, row],
				&bs,
				qpc(offset),
				params,
				|edge, origin, horizontal| {
					edge.chroma::<8, 1>([&mut plane.data], origin, stride, horizontal);
				},
			);
		}
	}
}

/// Calls `filter` with each edge to filter in order (8.7.2), where its first q0 sample is in a plane
/// with `N` samples a macroblock and rows `stride` apart, and whether it is horizontal.
#[inline(always)]
fn for_edges<const N: usize>(
	stride: usize,
	[col, row]: [usize; 2],
	bs: &[[[u8; 4]; 4]; 2],
	[qp, left, top]: [i32; 3],
	params: &SliceParams,
	mut filter: impl FnMut(&Edge, usize, bool),
) {
	let start = (row * N + PAD) * stride + col * N + PAD;
	for (dir, edges) in bs.iter().enumerate() {
		let neighbour = if dir == 0 { left } else { top };
		// Chroma edges 0 and 1 share bS with luma edges 0 and 2.
		for (i, &strengths) in edges.iter().step_by(16 / N).enumerate() {
			if strengths == [0; 4] {
				continue;
			}
			let qp_av = if i == 0 { (qp + neighbour + 1) >> 1 } else { qp };
			let index_a = (qp_av + params.alpha_offset).clamp(0, 51) as usize;
			let index_b = (qp_av + params.beta_offset).clamp(0, 51) as usize;
			if ALPHA[index_a] == 0 || BETA[index_b] == 0 {
				continue;
			}
			let origin = start + 4 * i * if dir == 0 { 1 } else { stride };
			filter(&Edge::new(strengths, index_a, index_b), origin, dir == 1);
		}
	}
}

/// bS of every luma edge of macroblock `addr`, by [vertical, horizontal][edge][4x4 block
/// along it], with the left and top macroblock edges filtered where `outer` says (8.7.2.1).
fn strengths(motion: &Motion, mbs: &Mbs, addr: usize, outer: [bool; 2]) -> [[[u8; 4]; 4]; 2] {
	let mut bs = [[[0u8; 4]; 4]; 2];
	// With an 8x8 transform, only luma edges 0 and 2 are filtered (8.7).
	let step = if mbs.transform_8x8[addr] { 2 } else { 1 };
	let neighbours = [addr.wrapping_sub(1), addr.wrapping_sub(mbs.width)];
	if motion.intra[addr] {
		for (dir, edges) in bs.iter_mut().enumerate() {
			if outer[dir] {
				edges[0] = [4; 4];
			}
			for edge in (step..4).step_by(step) {
				edges[edge] = [3; 4];
			}
		}
		return bs;
	}
	let q = Block::new(motion, mbs, addr);
	let uniform = mbs.uniform[addr];
	for (dir, edges) in bs.iter_mut().enumerate() {
		if outer[dir] {
			let paddr = neighbours[dir];
			edges[0] = if motion.intra[paddr] {
				[4; 4]
			} else {
				let p = Block::new(motion, mbs, paddr);
				// Align the left neighbour's right column or the top one's bottom row
				// with q. Only the four bits on this edge are read.
				let (offset, stride) = if dir == 0 { (3, 4) } else { (12, 1) };
				if uniform && mbs.uniform[paddr] {
					let bs = p.motion_strength(0, &q, 0);
					let coded = (p.coded >> offset) | q.coded;
					core::array::from_fn(|k| if coded & (1 << (k * stride)) != 0 { 2 } else { bs })
				} else {
					core::array::from_fn(|k| p.strength(k * stride + offset, &q, k * stride))
				}
			};
		}
		if uniform && q.coded == 0 {
			continue;
		}
		// Shift each p block's coded bit onto its q neighbour. Bits crossing a row
		// boundary land on an outer edge, which the inner loop never reads.
		let distance = if dir == 0 { 1 } else { 4 };
		let coded = q.coded | (q.coded << distance);
		for edge in (step..4).step_by(step) {
			edges[edge] = core::array::from_fn(|k| {
				let qb = if dir == 0 { edge + 4 * k } else { k + 4 * edge };
				if uniform {
					2 * ((coded >> qb) as u8 & 1)
				} else {
					q.strength(qb - distance, &q, qb)
				}
			});
		}
	}
	bs
}

/// An inter macroblock's motion and coded blocks, as bS compares them.
struct Block<'a> {
	coded: u16,
	refs: &'a [[u64; 4]; 2],
	mv: &'a [[[i16; 2]; 16]; 2],
}

impl<'a> Block<'a> {
	fn new(motion: &'a Motion, mbs: &Mbs, addr: usize) -> Self {
		Self {
			coded: mbs.coded[addr],
			refs: &motion.refs[addr],
			mv: &motion.mv[addr],
		}
	}

	/// The boundary strength between this macroblock's 4x4 block `p` and `q`'s block `qb`,
	/// both raster indices, neither macroblock intra.
	#[inline(always)]
	fn strength(&self, p: usize, q: &Block<'_>, qb: usize) -> u8 {
		if (self.coded >> p) & 1 != 0 || (q.coded >> qb) & 1 != 0 {
			return 2;
		}
		self.motion_strength(p, q, qb)
	}

	#[inline(always)]
	fn motion_strength(&self, p: usize, q: &Block<'_>, qb: usize) -> u8 {
		let motion = |b: &Block<'_>, blk: usize| {
			let b8 = part8(blk);
			([b.refs[0][b8], b.refs[1][b8]], b.mv[0][blk], b.mv[1][blk])
		};
		let (pm, qm) = (motion(self, p), motion(q, qb));
		// Most neighbours move alike, which `differs` would find the long way.
		u8::from(pm != qm && differs(pm, qm))
	}
}

/// Whether two blocks' motion, each the pictures it predicts from by list (0 for none) and
/// its list 0 and list 1 vectors, differs enough for a boundary strength of 1: other pictures,
/// another count of vectors, or vectors for the same picture 4 quarter samples apart (8.7.2.1).
/// The pictures are compared whatever list or index names them.
fn differs((pr, p0, p1): ([u64; 2], [i16; 2], [i16; 2]), (qr, q0, q1): ([u64; 2], [i16; 2], [i16; 2])) -> bool {
	let far = |a: [i16; 2], b: [i16; 2]| {
		(i32::from(a[0]) - i32::from(b[0])).abs() >= 4 || (i32::from(a[1]) - i32::from(b[1])).abs() >= 4
	};
	let count = |r: [u64; 2]| usize::from(r[0] != 0) + usize::from(r[1] != 0);
	if count(pr) != count(qr) {
		return true;
	}
	if count(pr) == 1 {
		let (pref, pmv) = if pr[0] != 0 { (pr[0], p0) } else { (pr[1], p1) };
		let (qref, qmv) = if qr[0] != 0 { (qr[0], q0) } else { (qr[1], q1) };
		return pref != qref || far(pmv, qmv);
	}
	let straight = pr == qr;
	let crossed = pr[0] == qr[1] && pr[1] == qr[0];
	if !straight && !crossed {
		return true;
	}
	if pr[0] != pr[1] {
		// Two pictures: compare the vectors for each.
		return if straight {
			far(p0, q0) || far(p1, q1)
		} else {
			far(p0, q1) || far(p1, q0)
		};
	}
	// Both vectors of each block for one picture: either pairing may match.
	(far(p0, q0) || far(p1, q1)) && (far(p0, q1) || far(p1, q0))
}

/// The 8x8 block holding raster 4x4 block `blk`.
fn part8(blk: usize) -> usize {
	(blk % 4) / 2 + 2 * (blk / 8)
}

/// One edge's filter inputs (8.7.2.2), with each bS repeated over its quarter of the lines.
pub(crate) struct Edge {
	bs: [u8; 4],
	alpha: u8,
	beta: u8,
	/// Chroma's clipping limit by bS for the weak filter, tC0 + 1 or 0 for a bS of 0, in every byte.
	tc: &'static [u32; 4],
}

impl Edge {
	/// # Panics
	///
	/// When some bS are 4 and others not, which no edge has: 4 is a macroblock edge with an
	/// intra macroblock on either side, so all of it.
	pub(crate) fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		assert!(bs == [4; 4] || !bs.contains(&4), "an edge's bS of 4 is all of it");
		// Include bS 0 so inactive quarters need no branch. A nonzero bS can
		// have tC0 = 0, but its chroma limit tC0 + 1 is always positive.
		const TC: [[u32; 4]; TC0.len()] = {
			let mut tc = [[0; 4]; TC0.len()];
			let mut i = 0;
			while i < TC0.len() {
				let [a, b, c] = TC0[i];
				tc[i] = [
					0,
					u32::from_ne_bytes([a + 1; 4]),
					u32::from_ne_bytes([b + 1; 4]),
					u32::from_ne_bytes([c + 1; 4]),
				];
				i += 1;
			}
			tc
		};
		Self {
			bs,
			alpha: ALPHA[index_a],
			beta: BETA[index_b],
			tc: &TC[index_a],
		}
	}

	/// Filters the 16 lines of a luma edge whose first q0 sample is `data[origin]`. The rows it
	/// touches must be whole, `stride` samples from the first it touches, as a padded plane's are.
	pub(crate) fn luma(&self, data: &mut [u8], origin: usize, stride: usize, horizontal: bool) {
		if horizontal {
			let data = &mut data[origin - 4 * stride..];
			let mut s = [[0; 16]; 8];
			let mut rows = &*data;
			for s in &mut s {
				*s = *next_row(&mut rows, stride);
			}
			let mut out = s;
			self.lanes::<16, false>(&s, &mut out);
			// p3 and q3 pass through.
			let mut rows = &mut data[stride..];
			for out in &out[1..7] {
				*next_row_mut(&mut rows, stride) = *out;
			}
		} else {
			let data = &mut data[origin - 4..];
			let mut rows = &*data;
			let s = transpose::to_lanes::<16>(|_| u64::from_le_bytes(*next_row(&mut rows, stride)));
			let mut out = s;
			self.lanes::<16, false>(&s, &mut out);
			// p3 and q3 go back as they came.
			let mut rows = data;
			for line in transpose::to_lines(&out) {
				*next_row_mut(&mut rows, stride) = line.to_le_bytes();
			}
		}
	}

	/// Filters the 8 lines of a chroma edge in each of `planes`, `N` in all, as
	/// [`luma`](Self::luma) does. A vertical edge loads p3 to q3 but uses only p1 to q1.
	pub(crate) fn chroma<const N: usize, const PLANES: usize>(
		&self,
		mut planes: [&mut [u8]; PLANES],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		let mut s = [[0; N]; 8];
		for (p, data) in planes.iter().enumerate() {
			let lanes: [[u8; 8]; 4] = if horizontal {
				let mut rows = &data[origin - 2 * stride..];
				core::array::from_fn(|_| *next_row(&mut rows, stride))
			} else {
				let mut rows = &data[origin - 4..];
				let lanes = transpose::to_lanes::<8>(|_| u64::from_le_bytes(*next_row(&mut rows, stride)));
				core::array::from_fn(|i| lanes[i + 2])
			};
			for (s, lanes) in s[2..6].iter_mut().zip(&lanes) {
				s[8 * p..8 * p + 8].copy_from_slice(lanes);
			}
		}
		let mut out = s;
		self.lanes::<N, true>(&s, &mut out);
		// Only p0 and q0 change.
		for (p, data) in planes.iter_mut().enumerate() {
			let [p0, q0]: [[u8; 8]; 2] = core::array::from_fn(|i| *out[3 + i][8 * p..].first_chunk().expect("8 lanes"));
			if horizontal {
				let mut rows = &mut data[origin - stride..];
				*next_row_mut(&mut rows, stride) = p0;
				*next_row_mut(&mut rows, stride) = q0;
			} else {
				// Interleaving the two avoids a full inverse transpose.
				let mut rows = &mut data[origin - 4..];
				for pairs in transpose::interleave(p0, q0) {
					for k in 0..4 {
						let row: &mut [u8; 8] = next_row_mut(&mut rows, stride);
						row[3..5].copy_from_slice(&((pairs >> (16 * k)) as u16).to_le_bytes());
					}
				}
			}
		}
	}

	/// Filters the eight samples p3 to q3 in each lane of `s` into `out`.
	#[inline(always)]
	fn lanes<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		if self.bs[0] == 4 {
			self.strong::<N, CHROMA>(s, out);
		} else {
			self.weak::<N, CHROMA>(s, out);
		}
	}

	/// filterSamplesFlag (8-333) of one line.
	#[inline(always)]
	fn on(&self, p1: u8, p0: u8, q0: u8, q1: u8) -> bool {
		(p0.abs_diff(q0) < self.alpha) & (p1.abs_diff(p0) < self.beta) & (q1.abs_diff(q0) < self.beta)
	}

	/// Each lane's chroma clipping limit. Two whole halves keep it in registers, where filling its
	/// lanes one by one would not.
	#[inline(always)]
	fn limits<const N: usize, const CHROMA: bool>(&self) -> [u8; N] {
		// A bS of 4 never gets here.
		let [a, b, c, d] = self.bs.map(|bs| u64::from(self.tc[usize::from(bs & 3)]));
		let halves = if CHROMA {
			// Two lines each, the same in every plane.
			let pair = |v: u64| v & 0xffff;
			[pair(a) | pair(b) << 16 | pair(c) << 32 | pair(d) << 48; 2]
		} else {
			[a | b << 32, c | d << 32]
		};
		let mut limits = [0; N];
		for (limits, half) in limits.as_chunks_mut::<8>().0.iter_mut().zip(halves) {
			*limits = half.to_le_bytes();
		}
		limits
	}

	/// [`lanes`](Self::lanes) where every bS is under 4 (8-334 to 8-345). Each step stays within a
	/// byte, so a vector register holds all 16 lines of a luma edge.
	#[inline(always)]
	fn weak<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let limits = self.limits::<N, CHROMA>();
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
	fn strong<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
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

/// Takes the next `stride` samples off `rows` and returns the first `N`, for one bounds check a row.
#[inline(always)]
fn next_row<'a, const N: usize>(rows: &mut &'a [u8], stride: usize) -> &'a [u8; N] {
	let row = rows.split_off(..stride).expect("a whole row");
	row.first_chunk().expect("N samples")
}

/// [`next_row`] to write.
#[inline(always)]
fn next_row_mut<'a, const N: usize>(rows: &mut &'a mut [u8], stride: usize) -> &'a mut [u8; N] {
	let row = rows.split_off_mut(..stride).expect("a whole row");
	row.first_chunk_mut().expect("N samples")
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
	/// order: taking an array of them would spill it, and stall reloading pairs of its lines.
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
			let top: [uint8x8_t; 8] = core::array::from_fn(|k| vcreate_u8(line(k)));
			let cols = transpose(core::array::from_fn(|k| vcombine_u8(top[k], vcreate_u8(line(k + 8)))));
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
			transpose(core::array::from_fn(|k| join(line(k), 0))).map(|c| halves(c)[0])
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
			let top = transpose(core::array::from_fn(|k| join(line(k), 0)), false);
			let bottom = transpose(core::array::from_fn(|k| join(line(k + 8), 0)), false);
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
			let pairs = transpose(core::array::from_fn(|k| join(line(k), 0)), false);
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
