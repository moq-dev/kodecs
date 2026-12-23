use super::*;
use crate::rng::Rng;

/// CABAC's largest levels, past what a conforming stream scales to, are refused rather
/// than overflowing.
#[test]
fn out_of_range() {
	let mut levels = [0; 16];
	levels[0] = 1 << 15;
	assert_eq!(scale(&levels, 0, 51, None, &[255; 16], &mut [0; 16]), Err(Error::Range));
	assert_eq!(luma_dc(&levels, 51, 255, &mut [0; 16]), Err(Error::Range));
	assert_eq!(chroma_dc(&[1 << 15; 4], 39, 255), Err(Error::Range));
	assert_eq!(scale8x8(&[levels; 4], 51, &[255; 64]), Err(Error::Range));
	// At qP 0, DC scales by 10: 3276 is the largest level within 16 bits.
	levels[0] = 3276;
	scale(&levels, 0, 0, None, &[16; 16], &mut [0; 16]).unwrap();
	levels[0] = 3277;
	assert_eq!(scale(&levels, 0, 0, None, &[16; 16], &mut [0; 16]), Err(Error::Range));
}

/// The vector transforms match the scalar ones over the whole range [`bounded`] allows, past
/// what 16-bit lanes would hold, and over residuals small enough not to clip.
#[test]
fn lanes_match_scalar() {
	type Add<const N: usize> = fn(&[i32; N], &mut [u8], usize);
	fn check<const N: usize>(rng: &mut Rng, add: Add<N>, scalar: Add<N>) {
		let bits = 1 + rng.below(16) as u32;
		let sparse = rng.below(4);
		// Extremes all of one sign reach the transforms' largest sums.
		let extreme: i32 = [i16::MIN, i16::MAX][rng.below(2) as usize].into();
		let d: [i32; N] = std::array::from_fn(|_| match rng.below(16) {
			_ if bits == 16 && sparse == 0 => extreme,
			i if i < sparse => 0,
			_ => (rng.next() as i16 >> (16 - bits)).into(),
		});
		let size = N.isqrt();
		let stride = size + rng.below(5) as usize;
		let mut want: Vec<u8> = (0..stride * (size - 1) + size).map(|_| rng.next() as u8).collect();
		let mut got = want.clone();
		scalar(&d, &mut want, stride);
		add(&d, &mut got, stride);
		assert_eq!(got, want, "stride {stride}, coefficients {d:?}");
	}
	let mut rng = Rng::new(5);
	for _ in 0..20_000 {
		check(&mut rng, add4x4, scalar::add4x4);
		check(&mut rng, add8x8, scalar::add8x8);
	}
}
