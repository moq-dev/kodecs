use super::*;
use crate::rng::Rng;

/// A block's pictures by list, 0 for none, and vectors.
type Block = ([u64; 2], [[i16; 2]; 2]);

/// Block `k`'s motion in macroblock `addr`.
fn motion_of(motion: &Motion, addr: usize, k: usize) -> Block {
	let b8 = k % 4 / 2 + k / 8 * 2;
	(motion.refs[addr].map(|refs| refs[b8]), motion.mv[addr].map(|mv| mv[k]))
}

/// Whether two blocks' motion alone gives a bS of 1, case by case as 8.7.2.1 lists them.
fn differs((pr, pv): Block, (qr, qv): Block) -> bool {
	let far = |a: [i16; 2], b: [i16; 2]| a[0].abs_diff(b[0]) >= 4 || a[1].abs_diff(b[1]) >= 4;
	let used = |r: [u64; 2]| (0..2).filter(move |&l| r[l] != 0).collect::<Vec<_>>();
	match (&used(pr)[..], &used(qr)[..]) {
		(&[p], &[q]) => pr[p] != qr[q] || far(pv[p], qv[q]),
		([_, _], [_, _]) => {
			let straight = pr == qr && !far(pv[0], qv[0]) && !far(pv[1], qv[1]);
			let crossed = pr == [qr[1], qr[0]] && !far(pv[0], qv[1]) && !far(pv[1], qv[0]);
			!straight && !crossed
		}
		_ => true,
	}
}

/// Every edge of random macroblocks matches the rule applied a block at a time.
#[test]
fn matches_blocks() {
	crate::decode::mc::each_vectors(|_| check_matches_blocks());
}

fn check_matches_blocks() {
	let mut rng = Rng::new(3);
	let mut seen = [0; 5];
	for _ in 0..50_000 {
		let mut motion = Motion::new();
		motion.reset_motion(4).unwrap();
		let mut mbs = Mbs::default();
		mbs.reset_picture(2, 2).unwrap();
		let (intra, pictures, lists) = (rng.below(3) == 0, 1 + rng.below(2), 1 + rng.below(3));
		let spread = [1, 2, 4, 12][rng.below(4) as usize];
		let centre = [0, i16::MIN, i16::MAX][rng.below(3) as usize];
		for addr in 1..4 {
			mbs.transform_8x8[addr] = rng.below(4) == 0;
			mbs.coded[addr] = [0, rng.next() & rng.next(), rng.next()][rng.below(3) as usize] as u16;
			motion.intra[addr] = intra && rng.below(2) == 0;
			if motion.intra[addr] {
				continue;
			}
			if rng.below(2) == 0 {
				// One motion throughout, mostly that of its neighbours too.
				mbs.uniform[addr] = true;
				let used = if lists == 1 { 1 } else { 1 + rng.below(3) };
				for l in (0..2).filter(|l| used >> l & 1 != 0) {
					motion.refs[addr][l] = [1 + rng.below(pictures); 4];
					motion.mv[addr][l] = [[0; 2].map(|_| centre.wrapping_add(4 * i16::from(rng.below(6) == 0))); 16];
				}
				continue;
			}
			for b8 in 0..4 {
				// List 0 alone, as in a P slice, or either, or both.
				let used = if lists == 1 { 1 } else { 1 + rng.below(3) };
				for l in (0..2).filter(|l| used >> l & 1 != 0) {
					motion.refs[addr][l][b8] = 1 + rng.below(pictures);
					for k in [0, 1, 4, 5].map(|k| k + b8 % 2 * 2 + b8 / 2 * 8) {
						// Wrapping leaves some vectors the whole range apart.
						motion.mv[addr][l][k] = [0; 2].map(|_| centre.wrapping_add(rng.below(spread) as i16));
					}
				}
			}
		}
		let outer = [0; 2].map(|_| rng.below(4) != 0);
		let rows = [0, 1].map(|row| Row::new(&motion, &mbs, row));
		let got = strengths(rows.each_ref(), 1, outer);
		for edge in 0..8 {
			let (dir, i) = (edge / 4, edge % 4);
			let want: [u8; 4] = core::array::from_fn(|k| {
				let q = if dir == 0 { i + 4 * k } else { k + 4 * i };
				let distance = if dir == 0 { 1 } else { 4 };
				let (addr, p) = match i {
					0 => ([2, 1][dir], q + 3 * distance),
					_ => (3, q - distance),
				};
				if (i == 0 && !outer[dir]) || (i % 2 == 1 && mbs.transform_8x8[3]) {
					0
				} else if motion.intra[3] || motion.intra[addr] {
					if i == 0 { 4 } else { 3 }
				} else if mbs.coded[3] >> q & 1 != 0 || mbs.coded[addr] >> p & 1 != 0 {
					2
				} else {
					differs(motion_of(&motion, addr, p), motion_of(&motion, 3, q)).into()
				}
			});
			assert_eq!(
				got.edge(edge),
				want,
				"edge {edge}, outer {outer:?}, {mbs:?}, {motion:?}"
			);
			assert_eq!(got.edges() >> (4 * edge) & 15, u32::from(want != [0; 4]), "edge {edge}");
			for bs in want {
				seen[usize::from(bs)] += 1;
			}
		}
	}
	assert!(seen.iter().all(|&n| n > 50_000), "every bS comes up: {seen:?}");
}

/// The vector compare matches the scalar one, up to vectors a whole range apart.
#[test]
fn lanes_match_scalar() {
	crate::decode::mc::each_vectors(|_| check_lanes_match_scalar());
}

fn check_lanes_match_scalar() {
	let mut rng = Rng::new(6);
	for _ in 0..50_000 {
		let bits = 13 + rng.below(4) as u32;
		let [left, top, p, q]: [Vectors; 4] = core::array::from_fn(|_| {
			core::array::from_fn(|_| {
				[0; 2].map(|_| ((rng.next() as i16) >> (bits - 1)).wrapping_add(rng.below(4) as i16))
			})
		});
		assert_eq!(api::vector_masks(left, top, p, q), scalar::far([&left, &top], &p, &q));
		let wide = |v: Vectors| v.map(|v| v.map(|v| v.wrapping_mul(i16::MAX / 2)));
		let (left, top, p, q) = (wide(left), wide(top), wide(p), wide(q));
		assert_eq!(api::vector_masks(left, top, p, q), scalar::far([&left, &top], &p, &q));
	}
}

mod scalar {
	use super::Vectors;

	/// Compare vectors one block at a time.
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
