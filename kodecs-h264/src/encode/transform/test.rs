use super::*;
use crate::decode::transform::{FLAT_4X4, chroma_dc, luma_dc};
use crate::rng::Rng;

/// The DC transforms quantize what the decoder's DC scaling takes back to the coefficients'
/// scale.
#[test]
fn dc_round_trips() {
	let mut rng = Rng::new(3);
	for qp in [10, 26, 40] {
		for _ in 0..100 {
			let flat = rng.below(200) as i32 - 100;
			// A flat residual's 4x4 transform puts 16 times it in DC, which luma_dc and
			// scale return as 64 times it for the inverse transform's final shift.
			let dc = [16 * flat; 16];
			let mut levels = [0; 16];
			quant_luma_dc(&dc, qp, &mut levels);
			let mut back = [0; 16];
			luma_dc(&levels, qp, FLAT_4X4[0], &mut back).unwrap();
			let tolerance = 64 * (2.0 * 0.625 * 2f64.powf(f64::from(qp) / 6.0)) as i32 + 64;
			for b in back {
				assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
			}
			let mut levels = [0; 4];
			quant_chroma_dc(&[16 * flat; 4], qp, &mut levels);
			for b in chroma_dc(&levels, qp, FLAT_4X4[0]).unwrap() {
				assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
			}
		}
	}
}
