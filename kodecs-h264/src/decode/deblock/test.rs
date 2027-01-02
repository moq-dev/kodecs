use super::*;
use crate::decode::tables::{ALPHA, BETA, TC0, chroma_qp};
use crate::rng::Rng;

/// Filters one line of samples across an edge, p3 to p0 then q0 to q3 (8.7.2), with
/// `index_a` and `index_b` already clipped to 0..=51, or `None` when filterSamplesFlag leaves
/// it as it is. A chroma line reads only p1 to q1.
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

/// At indexA 16, all weak strengths have tC0 = 0. Only bS 0 leaves the
/// boundary alone. The other quarters still get a nonzero tC on both planes.
#[test]
fn zero_tc0() {
	let edge = Edge::new([0, 1, 2, 3], 16, 16);
	let line = [100, 100, 100, 100, 103, 103, 103, 103];
	let filtered = [100, 100, 100, 101, 102, 103, 103, 103];
	let mut data = [line; 16];
	edge.luma(data.as_flattened_mut(), 4, 8, false);
	assert_eq!(data[..4], [line; 4]);
	assert_eq!(data[4..], [filtered; 12]);

	let mut data = [line; 8];
	edge.chroma::<8, 1>([data.as_flattened_mut()], 4, 8, false);
	assert_eq!(data[..2], [line; 2]);
	assert_eq!(data[2..], [filtered; 6]);
}

/// Each edge filtered whole, its lines in lanes, matches [`filter_line`] on each
/// line alone: luma and chroma, one plane or two, across and along rows, at every bS,
/// indexA, and indexB, over samples close enough that most lines filter.
#[test]
fn edges_match_lines() {
	crate::decode::mc::each_vectors(|_| check_edges_match_lines());
}

fn check_edges_match_lines() {
	let mut rng = Rng::new(1);
	for _ in 0..20_000 {
		let chroma = rng.below(2) == 1;
		let horizontal = rng.below(2) == 1;
		let len = if chroma { 8 } else { 16 };
		let mut planes: [Plane; 2] = core::array::from_fn(|_| {
			let mut plane = Plane::allocate(32, 32).unwrap();
			let base = rng.below(256) as i32;
			let spread = [3, 9, 33, 256][rng.below(4) as usize];
			for v in &mut plane.data {
				*v = (base + rng.below(spread) as i32 - spread as i32 / 2).clamp(0, 255) as u8;
			}
			plane
		});
		// An edge's bS is 4 throughout or nowhere.
		let bs: [u8; 4] = if rng.below(4) == 0 {
			[4; 4]
		} else {
			core::array::from_fn(|_| rng.below(4) as u8)
		};
		let index_a = rng.below(52) as usize;
		let index_b = rng.below(52) as usize;

		let stride = planes[0].stride;
		let origin = (8 + PAD) * stride + 8 + PAD;
		let (across, along) = if horizontal { (stride, 1) } else { (1, stride) };
		let want = planes.clone().map(|mut want| {
			for k in 0..len {
				let at = |i: usize| origin + k * along + i * across - 4 * across;
				let line = core::array::from_fn(|i| want.data[at(i)]);
				if let Some(out) = filter_line(line, bs[k / (len / 4)], index_a, index_b, chroma) {
					for i in if chroma { 3..5 } else { 1..7 } {
						want.data[at(i)] = out[i];
					}
				}
			}
			want
		});

		let edge = Edge::new(bs, index_a, index_b);
		let mut together = planes.clone();
		for plane in &mut planes {
			if chroma {
				edge.chroma::<8, 1>([&mut plane.data], origin, stride, horizontal);
			} else {
				edge.luma(&mut plane.data, origin, stride, horizontal);
			}
		}
		let [cb, cr] = &mut together;
		if chroma {
			edge.chroma::<16, 2>([&mut cb.data, &mut cr.data], origin, stride, horizontal);
		}
		for (p, want) in want.iter().enumerate() {
			let case = format!("bS {bs:?}, indexA {index_a}, indexB {index_b}, horizontal {horizontal}, plane {p}");
			assert!(planes[p].data == want.data, "chroma {chroma}, {case}");
			assert!(!chroma || together[p].data == want.data, "both chroma planes, {case}");
		}
	}
}

#[test]
fn transposes() {
	crate::decode::mc::each_vectors(|_| check_transposes());
}

fn check_transposes() {
	let mut rng = Rng::new(2);
	for _ in 0..100 {
		let lines = core::array::from_fn(|_| rng.next().to_le_bytes());
		let lanes = api::transpose8(lines);
		assert_eq!(lanes, core::array::from_fn(|i| core::array::from_fn(|j| lines[j][i])));
		assert_eq!(api::transpose8(lanes), lines);
	}
}

#[test]
fn tables() {
	for i in 0..52 {
		let edge = Edge::new([0, 1, 2, 3], i, i);
		assert_eq!(edge.alpha, ALPHA[i]);
		assert_eq!(edge.beta, BETA[i]);
		assert_eq!(edge.limits[1..], TC0[i].map(|v| v + 1));
	}
	for qp in -12..=63 {
		assert_eq!(i32::from(api::chroma_qp(qp)), chroma_qp(qp.clamp(0, 51)));
	}
}

/// Identical Cb and Cr steps. At QP 22 the negative offset disables the
/// filter and the positive one lets the weak edge move by two samples.
#[test]
fn chroma_offsets() {
	let mut motion = Motion::new();
	motion.reset_motion(1).unwrap();
	motion.intra[0] = true;
	let mut mbs = Mbs::default();
	mbs.reset_picture(1, 1).unwrap();
	mbs.qp[0] = 22;
	for offsets in [[12, 12], [12, -12], [-12, 12]] {
		let params = SliceParams {
			disable: 0,
			alpha_offset: 0,
			beta_offset: 0,
			chroma_qp_offset: offsets,
		};
		let mut plane = Plane::allocate(8, 8).unwrap();
		let at = PAD * plane.stride + PAD;
		for y in 0..8 {
			let start = at + y * plane.stride;
			plane.data[start..start + 4].fill(100);
			plane.data[start + 4..start + 8].fill(104);
		}
		let mut planes = [Plane::allocate(16, 16).unwrap(), plane.clone(), plane];
		row(&mut planes, &motion, &mbs, &[params], 0);
		for (plane, offset) in planes[1..].iter().zip(offsets) {
			let want = if offset > 0 { [102, 102] } else { [100, 104] };
			assert_eq!(&plane.data[at + 3..at + 5], &want, "offsets {offsets:?}");
		}
	}
}

/// An uncoded block can still need filtering against a coded neighbour. Exercise every
/// quarter of either outer edge alone, and the all-zero case, against the scalar filter.
#[test]
fn sparse_outer_strengths() {
	let mut motion = Motion::new();
	motion.reset_motion(4).unwrap();
	let mut mbs = Mbs::default();
	mbs.reset_picture(2, 2).unwrap();
	mbs.uniform.fill(true);
	mbs.qp.fill(32);
	let params = SliceParams {
		disable: 0,
		alpha_offset: 0,
		beta_offset: 0,
		chroma_qp_offset: [0; 2],
	};
	let line = [100, 100, 100, 100, 104, 104, 104, 104];
	for horizontal in [false, true] {
		for mask in 0u16..16 {
			mbs.coded.fill(0);
			for k in 0..4 {
				let (addr, bit) = if horizontal { (1, 12 + k) } else { (2, 3 + 4 * k) };
				mbs.coded[addr] |= ((mask >> k) & 1) << bit;
			}
			let mut planes = [
				Plane::allocate(32, 32).unwrap(),
				Plane::allocate(16, 16).unwrap(),
				Plane::allocate(16, 16).unwrap(),
			];
			let mut expected = planes.clone();
			for (i, (input, output)) in planes.iter_mut().zip(&mut expected).enumerate() {
				let n = input.width / 2;
				let stride = input.stride;
				let (along, across) = if horizontal { (1, stride) } else { (stride, 1) };
				let qp = if i == 0 { 32 } else { chroma_qp(32) as usize };
				for j in 0..n {
					let strength = 2 * ((mask >> (j * 4 / n)) & 1) as u8;
					let filtered = filter_line(line, strength, qp, qp, i != 0).unwrap_or(line);
					for k in 0..8 {
						let at = (PAD + n) * (stride + 1) + j * along + k * across - 4 * across;
						input.data[at] = line[k];
						output.data[at] = filtered[k];
					}
				}
			}
			let rows = [0, 1].map(|row| Row::new(&motion, &mbs, row));
			macroblock(&mut planes, &params, rows.each_ref(), [1, 1]);
			for (got, want) in planes.iter().zip(&expected) {
				assert!(got.data == want.data, "horizontal={horizontal}, mask={mask}");
			}
		}
	}
}

/// Exhaust the three weak nibbles, including overlaps, with and without a strong override.
/// At QP 51 this step clips to a different delta for each weak strength.
#[test]
fn packed_strengths() {
	crate::decode::mc::each_vectors(|_| {
		let line = [80, 80, 80, 80, 176, 176, 176, 176];
		let filtered = [0, 1, 2, 3, 4].map(|bs| filter_line(line, bs, 51, 51, false).unwrap_or(line));
		for bits in 0..1u32 << 13 {
			let masks = [bits & 15, bits >> 4 & 15, bits >> 8 & 15, bits >> 12];
			let mut plane = [[0; 20]; 20];
			for row in &mut plane[4..] {
				row[..8].copy_from_slice(&line);
			}
			assert!(api::deblock(
				plane.as_flattened_mut(),
				&mut [],
				20,
				masks,
				[51; 3],
				0,
				0,
				None
			));
			for (i, quarter) in plane[4..].as_chunks::<4>().0.iter().enumerate() {
				let bs = if masks[3] != 0 {
					4
				} else {
					masks[..3]
						.iter()
						.rposition(|mask| mask & (1 << i) != 0)
						.map_or(0, |j| j + 1)
				};
				for row in quarter {
					assert_eq!(row[..8], filtered[bs], "masks {masks:?}, quarter {i}");
				}
			}
		}
	});
}

/// A macroblock whose neighbours have other QPs matches the scalar filter run over each line of each
/// edge in order, where some edges' QPs leave them unfiltered.
#[test]
fn edges_take_their_qp() {
	crate::decode::mc::each_vectors(|_| check_edges_take_their_qp());
}

fn check_edges_take_their_qp() {
	let mut rng = Rng::new(9);
	for case in 0..5_000 {
		let mut motion = Motion::new();
		motion.reset_motion(4).unwrap();
		motion.intra[3] = rng.below(4) == 0;
		let mut mbs = Mbs::default();
		mbs.reset_picture(2, 2).unwrap();
		for addr in 1..4 {
			mbs.qp[addr] = rng.below(52) as i8;
			mbs.coded[addr] = rng.next() as u16;
		}
		mbs.transform_8x8[3] = rng.below(2) == 0;
		let mut offset = || 2 * rng.below(13) as i32 - 12;
		let cb = offset();
		let cr = if case % 2 == 0 { cb } else { offset() };
		let params = SliceParams {
			disable: 0,
			alpha_offset: offset(),
			beta_offset: offset(),
			chroma_qp_offset: [cb, cr],
		};
		let mut planes = [
			Plane::allocate(32, 32).unwrap(),
			Plane::allocate(16, 16).unwrap(),
			Plane::allocate(16, 16).unwrap(),
		];
		for sample in planes.iter_mut().flat_map(|plane| &mut plane.data) {
			*sample = 128 + rng.below(8) as u8;
		}
		let mut want = planes.clone();
		let rows = [0, 1].map(|row| Row::new(&motion, &mbs, row));
		let strengths = strength::strengths(rows.each_ref(), 1, [true; 2]);
		for (p, plane) in want.iter_mut().enumerate() {
			let (n, stride) = (plane.width / 2, plane.stride);
			let qp = |addr: usize| match p {
				0 => mbs.qp[addr].into(),
				_ => chroma_qp((i32::from(mbs.qp[addr]) + params.chroma_qp_offset[p - 1]).clamp(0, 51)),
			};
			for edge in (0..8).filter(|edge| p == 0 || edge % 2 == 0) {
				let (dir, i) = (edge / 4, edge % 4);
				let qp = (qp(if i == 0 { [2, 1][dir] } else { 3 }) + qp(3) + 1) >> 1;
				let index = |offset: i32| (qp + offset).clamp(0, 51) as usize;
				let (across, along) = if dir == 0 { (1, stride) } else { (stride, 1) };
				let bs = strengths.edge(edge);
				for k in 0..n {
					let at = (PAD + n) * (stride + 1) + i * n / 4 * across + k * along - 4 * across;
					let line = core::array::from_fn(|j| plane.data[at + j * across]);
					let (a, b) = (index(params.alpha_offset), index(params.beta_offset));
					if let Some(line) = filter_line(line, bs[4 * k / n], a, b, p != 0) {
						for (j, sample) in line.into_iter().enumerate() {
							plane.data[at + j * across] = sample;
						}
					}
				}
			}
		}
		macroblock(&mut planes, &params, rows.each_ref(), [1, 1]);
		for (p, (got, want)) in planes.iter().zip(&want).enumerate() {
			assert!(got.data == want.data, "plane {p}, {params:?}, QPs {:?}", mbs.qp);
		}
	}
}

#[test]
fn rejects_without_writing() {
	let edge = Edge::new([4; 4], 40, 40);
	let mut samples = [100; 400];
	samples[4..].fill(104);
	let before = samples;
	for (horizontal, chroma, need) in [
		(false, false, 308),
		(true, false, 156),
		(true, true, 148),
		(false, true, 148),
	] {
		assert!(!api::filter_edge(
			&mut samples[..need - 1],
			&mut [],
			20,
			horizontal,
			chroma,
			edge
		));
		assert!(!api::filter_edge(
			&mut samples,
			&mut [],
			usize::MAX,
			horizontal,
			chroma,
			edge
		));
	}
	assert!(!api::deblock(
		&mut samples[..399],
		&mut [],
		20,
		[1; 4],
		[40; 3],
		0,
		0,
		None
	));
	// Reject a short second plane before either plane changes.
	let mut other = before;
	for horizontal in [false, true] {
		assert!(!api::filter_edge(&mut samples, &mut other, 20, horizontal, false, edge));
		assert!(!api::filter_edge(
			&mut samples,
			&mut other[..147],
			20,
			horizontal,
			true,
			edge
		));
	}
	assert!(!api::deblock(
		&mut samples,
		&mut other[..231],
		20,
		[1; 4],
		[40; 3],
		0,
		0,
		Some(0)
	));
	assert_eq!(samples, before);
	assert_eq!(other, before);
	assert!(api::edge([0, 0, 4, 0], 40, 40).is_none());
	assert!(api::edge([5; 4], 40, 40).is_none());
	assert!(api::edge([4; 4], 52, 40).is_none());
	assert!(api::edge([4; 4], 40, 52).is_none());
}
