use super::*;
use crate::decode::intra;
use crate::decode::mc::each_vectors;
use crate::rng::Rng;

/// Every prediction, and whether a mode is allowed, matches the decoder's, whichever neighbours
/// the block has.
#[test]
fn matches_the_decoder() {
	each_vectors(|vectors| {
		let mut rng = Rng::new(1);
		for n in 0..3200 {
			let mut plane = Plane::allocate(16, 16).unwrap();
			for sample in &mut plane.data {
				*sample = rng.next() as u8;
			}
			let has = |bit: u32| n >> bit & 1 != 0;
			let edges = Edges {
				left: has(0),
				top: has(1),
				top_left: has(2),
				top_right: has(3),
			};
			let (x, y) = (4 * rng.below(4) as usize, 4 * rng.below(4) as usize);
			let predictions = Predictions::new(&plane, x, y, edges);
			for mode in 0..9 {
				let allowed = intra::pred4x4(&mut plane, x, y, mode as u8, edges).is_ok();
				assert_eq!(
					predictions.allows(mode as u8),
					allowed,
					"{vectors:?}: mode {mode}, {edges:?}"
				);
				if allowed {
					for row in 0..4 {
						let at = (y + row + PAD) * plane.stride + x + PAD;
						assert_eq!(
							predictions.row(mode, row),
							&plane.data[at..at + 4],
							"{vectors:?}: mode {mode} row {row}, {edges:?}"
						);
					}
				}
			}
		}
	});
}
