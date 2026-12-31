use super::*;
use crate::rng::Rng;

/// Random rows of skipped, inter, and `I_PCM` macroblocks read as one slice written a macroblock
/// at a time, with `I_PCM` at every bit offset right after a skip run that began in a row above.
#[test]
fn rows_join_as_one_slice() {
	let ctx = |p| Context {
		p,
		b: false,
		transform_8x8: false,
		direct_8x8: true,
		extended_levels: false,
		refs: [1, 0],
		left: [-1; 8],
		top: [-1; 8],
	};
	let mut offsets = [0; 8];
	for seed in 0..400 {
		let mut rng = Rng::new(seed);
		let ctx = ctx(seed % 4 != 0);
		let (width, height) = (1 + rng.below(6) as usize, 1 + rng.below(6) as usize);
		// The slice header ends anywhere in a byte.
		let mut want = BitWriter::default();
		want.bits(rng.below(8) as u32, 0).unwrap();
		let mut got = want.clone();
		let (mut run, mut skipped) = (0, 0);
		for _ in 0..height {
			let mut row = RowBits::default();
			for x in 0..width {
				let mut mb = Mb::new();
				mb.kind = match rng.below(8) {
					0..=4 if ctx.p => Kind::Skip,
					5 | 6 if ctx.p => Kind::Inter16x16,
					_ => Kind::Pcm,
				};
				mb.mvd[0][0][0] = [rng.below(64) as i32 - 32, rng.below(64) as i32 - 32];
				mb.pcm.fill_with(|| rng.next() as u8);
				match mb.kind {
					Kind::Skip => run += 1,
					kind => {
						if ctx.p {
							want.ue(run).unwrap();
						}
						if kind == Kind::Pcm {
							if run as usize > x {
								offsets[want.len() % 8] += 1;
							}
							cavlc::write(&mut want, &ctx, &mb).unwrap();
						} else {
							let mut bits = BitWriter::default();
							cavlc::write(&mut bits, &ctx, &mb).unwrap();
							want.append(&bits);
						}
						run = 0;
					}
				}
				row.write(&ctx, &mb).unwrap();
			}
			row.append(&ctx, &mut skipped, &mut got).unwrap();
		}
		assert_eq!(skipped, run, "seed {seed}");
		assert_eq!(got.trailing().unwrap(), want.trailing().unwrap(), "seed {seed}");
	}
	assert!(
		offsets.iter().all(|&n| n > 0),
		"bit offsets without an I_PCM: {offsets:?}"
	);
}
