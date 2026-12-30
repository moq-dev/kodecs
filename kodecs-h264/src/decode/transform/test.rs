use super::*;
use crate::api::{add_block, add_block8, scale_block};
use crate::decode::tables::{NORM_ADJUST, NORM_CLASS, ZIGZAG, ZIGZAG_8X8};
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
	let mut levels8 = [[0; 16]; 4];
	levels8[0][0] = 1 << 15;
	assert_eq!(add_block8(levels8, [255; 64], 51, &mut [0; 64], 8), Err(Error::Range));
	// At qP 0, DC scales by 10: 3276 is the largest level within 16 bits.
	levels[0] = 3276;
	scale(&levels, 0, 0, None, &[16; 16], &mut [0; 16]).unwrap();
	levels[0] = 3277;
	assert_eq!(scale(&levels, 0, 0, None, &[16; 16], &mut [0; 16]), Err(Error::Range));
}

/// The vector transforms match the scalar ones over the whole 16-bit range that scaling allows, past
/// what 16-bit lanes would hold, and over residuals small enough not to clip.
#[test]
fn lanes_match_scalar() {
	crate::decode::mc::each_vectors(|_| lanes_match_scalar_once());
}

fn lanes_match_scalar_once() {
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

/// What `add` leaves of random 8-bit samples, the most their stride of 8 needs, matches adding the
/// residual of the coefficients `want` to them, or the samples themselves where it refuses.
fn check_add(
	rng: &mut Rng,
	add: impl Fn(&mut [u8]) -> Result<(), Error>,
	want: Option<impl Fn(&mut [u8])>,
	case: impl Fn() -> String,
) {
	let samples: [u8; 64] = std::array::from_fn(|_| rng.next() as u8);
	let (mut got, mut expected) = (samples, samples);
	let result = add(&mut got);
	assert_eq!(result.is_ok(), want.is_some(), "{}", case());
	if let Some(want) = want {
		want(&mut expected);
	}
	assert_eq!(got, expected, "{}", case());
}

/// Scaling in lanes matches 8.5.12.1 and 8.5.13.1 a coefficient at a time, for flat and other
/// lists, every QP, and levels small to past 16 bits, whose results some lists keep within them.
#[test]
fn scale_matches_equations() {
	crate::decode::mc::each_vectors(|_| scale_matches_equations_once());
}

fn scale_matches_equations_once() {
	/// The coefficients in raster order, or `None` where one is outside 16 bits.
	fn expected<const N: usize>(
		levels: [i32; N],
		weights: [u8; N],
		factor: impl Fn(usize) -> i32,
		at: impl Fn(usize) -> usize,
		shift: i32,
	) -> Option<[i32; N]> {
		let mut d = [0; N];
		for i in 0..N {
			let product = i64::from(levels[i]) * i64::from(weights[i]) * i64::from(factor(at(i)));
			let scaled = match shift {
				0.. => product << shift,
				_ => (product + (1 << (-shift - 1))) >> -shift,
			};
			d[at(i)] = i16::try_from(scaled).ok()?.into();
		}
		Some(d)
	}
	let mut rng = Rng::new(8);
	let (mut fits, mut wide) = (0, 0);
	for i in 0..100_000 {
		let (qp, bits, sparse) = (i % 52, 1 + rng.below(18) as u32, rng.below(4));
		let mut level = || match rng.below(4) {
			n if n < sparse => 0,
			_ => rng.next() as i32 >> (32 - bits),
		};
		let mut levels: [[i32; 16]; 4] = std::array::from_fn(|_| std::array::from_fn(|_| level()));
		let flat = rng.below(2) == 0;
		let mut weight = || {
			if flat {
				16
			} else {
				1 + (rng.next() as u8 >> (i % 8)).min(254)
			}
		};
		let list4: [u8; 16] = std::array::from_fn(|_| weight());
		let list8: [u8; 64] = std::array::from_fn(|_| weight());
		let rem = (qp % 6) as usize;

		let norm = |at: usize| NORM_ADJUST[rem][NORM_CLASS[at] as usize];
		let want4 = |levels| expected(levels, list4, norm, |i| ZIGZAG[i].into(), qp / 6 - 4);
		let got = scale_block(levels[0], None, list4, qp);
		assert_eq!(got.ok(), want4(levels[0]), "QP {qp}, {levels:?}, {list4:?}");
		// With the DC apart, the levels sit a scan position earlier, and the last is ignored.
		let dc = i32::from(rng.next() as i16);
		check_add(
			&mut rng,
			|dst| add_block(levels[0], None, list4, qp, dst, 8),
			want4(levels[0]).map(|d| move |dst: &mut [u8]| scalar::add4x4(&d, dst, 8)),
			|| format!("QP {qp}, {levels:?}, {list4:?}"),
		);
		let mut shifted = levels[0];
		shifted.rotate_right(1);
		shifted[0] = 0;
		let want = want4(shifted).map(|mut d| {
			d[0] = dc;
			d
		});
		assert_eq!(
			scale_block(levels[0], Some(dc), list4, qp).ok(),
			want,
			"QP {qp}, {levels:?}, {list4:?}"
		);
		check_add(
			&mut rng,
			|dst| add_block(levels[0], Some(dc), list4, qp, dst, 8),
			want.map(|d| move |dst: &mut [u8]| scalar::add4x4(&d, dst, 8)),
			|| format!("QP {qp}, DC {dc}, {levels:?}, {list4:?}"),
		);

		let norm = |at: usize| NORM_ADJUST_8X8[rem][NORM_CLASS_8X8[at / 8 % 4][at % 4]];
		if rng.below(2) == 0 {
			// Few levels, so more blocks fit.
			levels[1..].fill([0; 16]);
		}
		let levels: [i32; 64] = *levels.as_flattened().first_chunk().unwrap();
		let mut raster = [[0; 16]; 4];
		for (level, at) in levels.into_iter().zip(ZIGZAG_8X8) {
			raster[usize::from(at) / 16][usize::from(at) % 16] = level;
		}
		let want = expected(levels, list8, norm, |i| ZIGZAG_8X8[i].into(), qp / 6 - 6);
		check_add(
			&mut rng,
			|dst| add_block8(raster, list8, qp, dst, 8),
			want.map(|d| move |dst: &mut [u8]| scalar::add8x8(&d, dst, 8)),
			|| format!("QP {qp}, {levels:?}, {list8:?}"),
		);
		fits += u32::from(want.is_some());
		wide += u32::from(want.is_some() && levels.iter().any(|l| l.abs() >= 8192));
	}
	assert!(
		fits > 10_000 && wide > 100,
		"{fits} fit, {wide} of them with wide levels"
	);
	// The largest products, which no lane may wrap back into range.
	for (qp, weight) in (0..52).flat_map(|qp| (1..=255).map(move |weight| (qp, weight))) {
		for level in [-32769, -32768, -16384, 16384, 32767, 32768] {
			let mut levels = [0; 16];
			levels[usize::from(weight) % 16] = level;
			let norm = |at: usize| NORM_ADJUST[(qp % 6) as usize][NORM_CLASS[at] as usize];
			let want = expected(levels, [weight; 16], norm, |i| ZIGZAG[i].into(), qp / 6 - 4);
			let got = scale_block(levels, None, [weight; 16], qp);
			assert_eq!(got.ok(), want, "QP {qp}, weight {weight}, level {level}");
		}
	}
}

/// The normalization factors by QP remainder and position (8-317, 8-318), whose classes repeat every
/// four rows and columns.
const NORM_ADJUST_8X8: [[i32; 6]; 6] = [
	[20, 18, 32, 19, 25, 24],
	[22, 19, 35, 21, 28, 26],
	[26, 23, 42, 24, 33, 31],
	[28, 25, 45, 26, 35, 33],
	[32, 28, 51, 30, 40, 38],
	[36, 32, 58, 34, 46, 43],
];
const NORM_CLASS_8X8: [[usize; 4]; 4] = [[0, 3, 4, 3], [3, 1, 5, 1], [4, 5, 2, 5], [3, 1, 5, 1]];

/// DCs alone add what the whole transform does with each.
#[test]
fn dc_matches_transform() {
	crate::decode::mc::each_vectors(|_| dc_matches_transform_once());
}

fn dc_matches_transform_once() {
	fn check<const N: usize>(dc: [i32; N]) {
		let mut want: [u8; 80] = std::array::from_fn(|i| 51 * (i % 6) as u8);
		let mut got = want;
		for (i, &dc) in dc.iter().enumerate() {
			let mut d = [0; 16];
			d[0] = dc;
			add4x4(&d, &mut want[4 * i..], 20);
			assert!(crate::api::add_dc(dc, &mut got[4 * i..], 20));
		}
		assert_eq!(got, want, "DC {dc:?}");
	}
	for dc in i32::from(i16::MIN)..=i16::MAX.into() {
		check([dc]);
		check([dc, -(dc / 3)]);
		check([0, dc, 700 - dc / 5, dc % 512]);
	}
}
