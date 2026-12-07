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

	let qp = i32::from(mbs.qp[addr]);
	let qp_left = if left { i32::from(mbs.qp[addr - 1]) } else { 0 };
	let qp_top = if top { i32::from(mbs.qp[addr - mbs.width]) } else { 0 };
	let (luma, chroma) = planes.split_at_mut(1);
	let plane = &mut luma[0];
	let (x0, y0) = (16 * col, 16 * row);
	for (dir, edges) in bs.iter().enumerate() {
		for (edge, &strengths) in edges.iter().enumerate() {
			if strengths == [0; 4] {
				continue;
			}
			let neighbour = if dir == 0 { qp_left } else { qp_top };
			let qp_av = if edge == 0 { (qp + neighbour + 1) >> 1 } else { qp };
			let (x, y) = if dir == 0 {
				(x0 + 4 * edge, y0)
			} else {
				(x0, y0 + 4 * edge)
			};
			filter_edge(plane, x, y, dir == 1, 16, strengths, qp_av, params, false);
		}
	}

	for (c, plane) in chroma.iter_mut().enumerate() {
		let offset = params.chroma_qp_offset[c];
		let cqp = |qp: i32| chroma_qp((qp + offset).clamp(0, 51));
		let (x0, y0) = (8 * col, 8 * row);
		for (dir, edges) in bs.iter().enumerate() {
			// Chroma edges 0 and 1 share bS with luma edges 0 and 2.
			for (edge, &strengths) in edges.iter().step_by(2).enumerate() {
				if strengths == [0; 4] {
					continue;
				}
				let neighbour = if dir == 0 { qp_left } else { qp_top };
				let qp_av = if edge == 0 {
					(cqp(qp) + cqp(neighbour) + 1) >> 1
				} else {
					cqp(qp)
				};
				let (x, y) = if dir == 0 {
					(x0 + 4 * edge, y0)
				} else {
					(x0, y0 + 4 * edge)
				};
				filter_edge(plane, x, y, dir == 1, 8, strengths, qp_av, params, true);
			}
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
	for (dir, edges) in bs.iter_mut().enumerate() {
		if outer[dir] {
			let paddr = neighbours[dir];
			edges[0] = if motion.intra[paddr] {
				[4; 4]
			} else {
				let p = Block::new(motion, mbs, paddr);
				// The q block on the edge, and the p block across it: the left macroblock's
				// right column, or the top's bottom row.
				core::array::from_fn(|k| {
					let (qb, pb) = if dir == 0 { (4 * k, 4 * k + 3) } else { (k, k + 12) };
					p.strength(pb, &q, qb)
				})
			};
		}
		for edge in (step..4).step_by(step) {
			edges[edge] = core::array::from_fn(|k| {
				let (qb, pb) = if dir == 0 {
					(edge + 4 * k, edge + 4 * k - 1)
				} else {
					(k + 4 * edge, k + 4 * edge - 4)
				};
				q.strength(pb, &q, qb)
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

/// Filters one edge, `len` samples long, starting at (`x`, `y`): a vertical edge left of that
/// column, or with `horizontal` a horizontal edge above that row (8.7.2).
#[allow(clippy::too_many_arguments, reason = "an edge's geometry and its filter's inputs")]
fn filter_edge(
	plane: &mut Plane,
	x: usize,
	y: usize,
	horizontal: bool,
	len: usize,
	bs: [u8; 4],
	qp_av: i32,
	params: &SliceParams,
	chroma: bool,
) {
	let index_a = (qp_av + params.alpha_offset).clamp(0, 51) as usize;
	let index_b = (qp_av + params.beta_offset).clamp(0, 51) as usize;
	if ALPHA[index_a] == 0 || BETA[index_b] == 0 {
		return;
	}
	let stride = plane.stride;
	let origin = (y + PAD) * stride + x + PAD;
	let edge = Edge::new(bs, index_a, index_b);
	match (len, chroma) {
		(16, false) => edge.filter::<16, false>(&mut plane.data, origin, stride, horizontal),
		(8, true) => edge.filter::<8, true>(&mut plane.data, origin, stride, horizontal),
		_ => unreachable!("a luma edge is 16 samples long and a chroma edge 8"),
	}
}

/// One edge's filter inputs (8.7.2.2), with each bS repeated over its quarter of the lines.
struct Edge {
	bs: [u8; 4],
	alpha: i16,
	beta: i16,
	/// tC0 by bS, 0 where bS is 0 or 4.
	tc0: [i16; 5],
}

impl Edge {
	fn new(bs: [u8; 4], index_a: usize, index_b: usize) -> Self {
		let tc0 = |b: usize| i16::from(TC0[index_a][b]);
		Self {
			bs,
			alpha: ALPHA[index_a].into(),
			beta: BETA[index_b].into(),
			tc0: [0, tc0(0), tc0(1), tc0(2), 0],
		}
	}

	/// Filters the `N` lines of the edge whose first q0 sample is `data[origin]`, reading p3 to
	/// q3 (p1 to q1 for `CHROMA`) across it, as [`filter_line`] does each, but every line at once:
	/// the lines are loaded into lanes, transposed for a vertical edge, and filtered without
	/// branches, which the compiler vectorizes.
	#[inline(always)]
	fn filter<const N: usize, const CHROMA: bool>(
		&self,
		data: &mut [u8],
		origin: usize,
		stride: usize,
		horizontal: bool,
	) {
		let mut s = [[0u8; N]; 8];
		if horizontal {
			for (i, s) in s.iter_mut().enumerate() {
				if !CHROMA || (2..6).contains(&i) {
					let at = origin + i * stride - 4 * stride;
					*s = data[at..at + N].try_into().expect("N samples");
				}
			}
		} else {
			for k in 0..N {
				let at = origin + k * stride - 4;
				let line: &[u8; 8] = data[at..at + 8].try_into().expect("8 samples");
				for (i, s) in s.iter_mut().enumerate() {
					s[k] = line[i];
				}
			}
		}
		let mut out = s;
		self.lanes::<N, CHROMA>(&s, &mut out);
		// Chroma writes p0 and q0, and luma p2 to q2; the rest pass through.
		if horizontal {
			for (i, out) in out.iter().enumerate() {
				if (if CHROMA { 3..5 } else { 1..7 }).contains(&i) {
					let at = origin + i * stride - 4 * stride;
					data[at..at + N].copy_from_slice(out);
				}
			}
		} else {
			for k in 0..N {
				let at = origin + k * stride - 4;
				let line: &mut [u8; 8] = (&mut data[at..at + 8]).try_into().expect("8 samples");
				for (i, out) in out.iter().enumerate() {
					line[i] = out[k];
				}
			}
		}
	}

	/// [`filter_line`] on each lane of `s`, its eight samples p3 to q3 by lane, into `out`: one
	/// loop of selects without branches, which the compiler vectorizes across the lanes.
	#[inline(always)]
	fn lanes<const N: usize, const CHROMA: bool>(&self, s: &[[u8; N]; 8], out: &mut [[u8; N]; 8]) {
		let per = N / 4;
		let mut bs = [0i16; N];
		let mut tc0 = [0i16; N];
		for k in 0..N {
			let b = self.bs[k / per];
			bs[k] = b.into();
			tc0[k] = self.tc0[usize::from(b)];
		}
		let (alpha, beta) = (self.alpha, self.beta);
		let near_bound = (alpha >> 2) + 2;
		let [s3, s2, s1, s0, t0, t1, t2, t3] = s;
		let [_, o2, o1, o0, u0, u1, u2, _] = out;
		for k in 0..N {
			let (p3, p2, p1, p0) = (i16::from(s3[k]), i16::from(s2[k]), i16::from(s1[k]), i16::from(s0[k]));
			let (q0, q1, q2, q3) = (i16::from(t0[k]), i16::from(t1[k]), i16::from(t2[k]), i16::from(t3[k]));
			let filter = (bs[k] != 0) & ((p0 - q0).abs() < alpha) & ((p1 - p0).abs() < beta) & ((q1 - q0).abs() < beta);
			let ap = !CHROMA & ((p2 - p0).abs() < beta);
			let aq = !CHROMA & ((q2 - q0).abs() < beta);
			let tc0 = tc0[k];
			// bS < 4 (8-334 to 8-345).
			let tc = if CHROMA {
				tc0 + 1
			} else {
				tc0 + i16::from(ap) + i16::from(aq)
			};
			let delta = ((((q0 - p0) << 2) + (p1 - q1) + 4) >> 3).max(-tc).min(tc);
			let avg = (p0 + q0 + 1) >> 1;
			let wp1 = if ap {
				p1 + ((p2 + avg - (p1 << 1)) >> 1).max(-tc0).min(tc0)
			} else {
				p1
			};
			let wq1 = if aq {
				q1 + ((q2 + avg - (q1 << 1)) >> 1).max(-tc0).min(tc0)
			} else {
				q1
			};
			let wp0 = (p0 + delta).max(0).min(255);
			let wq0 = (q0 - delta).max(0).min(255);
			// bS == 4 (8-346 to 8-360).
			let near = (p0 - q0).abs() < near_bound;
			let (sp, sq) = (ap & near, aq & near);
			let sp2 = if sp {
				(2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3
			} else {
				p2
			};
			let sp1 = if sp { (p2 + p1 + p0 + q0 + 2) >> 2 } else { p1 };
			let sp0 = if sp {
				(p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3
			} else {
				(2 * p1 + p0 + q1 + 2) >> 2
			};
			let sq0 = if sq {
				(p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3
			} else {
				(2 * q1 + q0 + p1 + 2) >> 2
			};
			let sq1 = if sq { (p0 + q0 + q1 + q2 + 2) >> 2 } else { q1 };
			let sq2 = if sq {
				(2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3
			} else {
				q2
			};
			let strong = bs[k] == 4;
			let pick = |same: i16, weak: i16, strong_v: i16| {
				let v = if strong { strong_v } else { weak };
				(if filter { v } else { same }) as u8
			};
			o2[k] = pick(p2, p2, sp2);
			o1[k] = pick(p1, wp1, sp1);
			o0[k] = pick(p0, wp0, sp0);
			u0[k] = pick(q0, wq0, sq0);
			u1[k] = pick(q1, wq1, sq1);
			u2[k] = pick(q2, q2, sq2);
		}
	}
}

/// Filters one line of samples across an edge, p3 to p0 then q0 to q3 (8.7.2), with
/// `index_a` and `index_b` already clipped to 0..=51, or `None` when filterSamplesFlag leaves
/// it as it is. A chroma line reads only p1 to q1.
pub fn filter_line(line: [u8; 8], bs: u8, index_a: usize, index_b: usize, chroma: bool) -> Option<[u8; 8]> {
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
