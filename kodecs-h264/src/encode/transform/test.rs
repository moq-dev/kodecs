use super::*;
use crate::decode::tables::ZIGZAG;
use crate::decode::transform::{FLAT_4X4, chroma_dc, hadamard4, luma_dc};
use crate::encode::kernels::test::QUANT;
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
			let dc = (16 * flat) as i16;
			let mut back = [0; 16];
			luma_dc(&quant_luma_dc([dc; 16], qp), qp, FLAT_4X4[0], &mut back).unwrap();
			let tolerance = 64 * (2.0 * 0.625 * 2f64.powf(f64::from(qp) / 6.0)) as i32 + 64;
			for b in back {
				assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
			}
			for b in chroma_dc(&quant_chroma_dc([dc; 4], qp), qp, FLAT_4X4[0]).unwrap() {
				assert!((b - 64 * flat).abs() <= tolerance, "qp {qp}: {b} for {flat}");
			}
		}
	}
}

/// Both match the equations at every QP, for any coefficients and the furthest ones from 0.
#[test]
fn matches_the_equations() {
	let mut rng = Rng::new(4);
	for n in 0..20_000 {
		let qp = n % 52;
		let dc: [i16; 16] = std::array::from_fn(|_| match n / 52 % 3 {
			0 => rng.next() as i16,
			1 => [i16::MIN, i16::MAX][rng.below(2) as usize],
			_ => rng.below(512) as i16 - 256,
		});
		let level = |value: i32| {
			let bits = 16 + qp / 6;
			let quant = i64::from(QUANT[(qp % 6) as usize][0]);
			let magnitude = (i64::from(value.unsigned_abs()) * quant + (1i64 << bits) / 3) >> bits;
			magnitude as i32 * value.signum()
		};
		let f = hadamard4(&dc.map(i32::from));
		let want: [i32; 16] = std::array::from_fn(|i| level(f[usize::from(ZIGZAG[i])] >> 1));
		assert_eq!(quant_luma_dc(dc, qp), want, "QP {qp}: {dc:?}");
		let chroma = *dc.first_chunk().unwrap();
		let [a, b, c, d] = chroma.map(i32::from);
		let want = [a + b + c + d, a - b + c - d, a + b - c - d, a - b - c + d].map(level);
		assert_eq!(quant_chroma_dc(chroma, qp), want, "QP {qp}: {chroma:?}");
	}
}
