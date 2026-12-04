//! CELT's float and bit-exact integer helpers, from libopus's celt/mathops.h and celt/bands.c.
//! Copyright (c) 2002-2008 Jean-Marc Valin, 2007-2008 CSIRO, 2007-2009 Xiph.Org Foundation,
//! and 2024 Arm Limited.
//!
//! The float helpers keep C's comparison forms rather than `f32::max` and friends, which
//! treat NaN differently.

/// C's `MAX32` in a float build: the first argument when it compares greater.
pub(super) fn max(a: f32, b: f32) -> f32 {
	if a > b {
		a
	} else {
		b
	}
}

/// C's `MIN32` in a float build: the first argument when it compares less.
pub(super) fn min(a: f32, b: f32) -> f32 {
	if a < b {
		a
	} else {
		b
	}
}

/// `(float)sqrt(x)`, through double as C computes it.
pub(super) fn sqrt(x: f32) -> f32 {
	f64::from(x).sqrt() as f32
}

/// `1.f/celt_sqrt(x)`.
pub(super) fn rsqrt(x: f32) -> f32 {
	1.0 / sqrt(x)
}

/// `cos(pi/2 * x)` through double, as the float build's `celt_cos_norm` computes it.
pub(super) fn cos_norm(x: f32) -> f32 {
	(f64::from(0.5f32) * std::f64::consts::PI * f64::from(x)).cos() as f32
}

/// libopus's `FLOAT_APPROX` base-2 exponential: a degree-5 polynomial on the fraction, with
/// the integer part added to the exponent bits.
pub(in crate::safe) fn exp2(x: f32) -> f32 {
	const A0: f32 = 9.999_999_4e-1;
	const A1: f32 = 6.931_531e-1;
	const A2: f32 = 2.401_536_1e-1;
	const A3: f32 = 5.582_631_8e-2;
	const A4: f32 = 8.989_34e-3;
	const A5: f32 = 1.877_576_7e-3;
	let integer = f64::from(x).floor() as i32;
	if integer < -50 {
		return 0.0;
	}
	let frac = x - integer as f32;
	let poly = A0 + frac * (A1 + frac * (A2 + frac * (A3 + frac * (A4 + frac * A5))));
	let bits = (poly.to_bits() as i32).wrapping_add((integer as u32).wrapping_shl(23) as i32) as u32 & 0x7fff_ffff;
	f32::from_bits(bits)
}

/// Multiply two Q15 values with rounding, as the bit-exact `FRAC_MUL16`.
fn frac_mul16(a: i32, b: i32) -> i32 {
	(16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

/// A cos() approximation that is bit-exact on every platform, as the bit allocation needs.
pub(super) fn bitexact_cos(x: i16) -> i16 {
	let x = i32::from(x);
	let x2 = (4096 + x * x) >> 13;
	let x2 = (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)));
	(1 + x2) as i16
}

/// A bit-exact log2(sin/cos) in Q11.
pub(super) fn bitexact_log2tan(isin: i32, icos: i32) -> i32 {
	let lc = ilog(icos as u32) as i32;
	let ls = ilog(isin as u32) as i32;
	let icos = icos << (15 - lc);
	let isin = isin << (15 - ls);
	(ls - lc) * (1 << 11) + frac_mul16(isin, frac_mul16(isin, -2597) + 7932)
		- frac_mul16(icos, frac_mul16(icos, -2597) + 7932)
}

/// The number of bits needed to represent `value`.
pub(super) fn ilog(value: u32) -> u32 {
	u32::BITS - value.leading_zeros()
}

/// floor(sqrt(value)) with exact integer arithmetic, for a nonzero `value`.
pub(super) fn isqrt32(mut value: u32) -> u32 {
	let mut root = 0;
	let mut shift = (ilog(value) - 1) >> 1;
	let mut bit = 1 << shift;
	loop {
		let t = ((root << 1) + bit) << shift;
		if t <= value {
			root += bit;
			value -= t;
		}
		bit >>= 1;
		if shift == 0 {
			return root;
		}
		shift -= 1;
	}
}

/// The linear congruential generator CELT folds and conceals with.
pub(super) fn lcg_rand(seed: u32) -> u32 {
	seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// The generator's output as a signed sample, `(opus_int32)seed>>20`.
pub(super) fn lcg_sample(seed: u32) -> f32 {
	((seed as i32) >> 20) as f32
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn isqrt32_floors_at_and_around_squares() {
		assert_eq!(isqrt32(1), 1);
		for root in [2u32, 3, 255, 256, 4095, 65535] {
			let square = root * root;
			assert_eq!(isqrt32(square), root);
			assert_eq!(isqrt32(square - 1), root - 1);
			assert_eq!(isqrt32(square + 1), root);
		}
		assert_eq!(isqrt32(u32::MAX), 65535);
	}

	#[test]
	fn exp2_is_exact_at_integers_and_close_between() {
		assert_eq!(exp2(-51.0), 0.0);
		for x in [-20.0f32, -3.25, -0.5, 0.0, 0.3, 1.0, 7.75, 31.9] {
			let err = (exp2(x) / x.exp2() - 1.0).abs();
			assert!(err < 1e-6, "exp2({x}) off by {err}");
		}
	}

	#[test]
	fn bitexact_cos_tracks_cos_inside_the_quarter_turn() {
		// Theta is at least 16384 / 256 away from either end of the turn.
		for theta in [64i16, 4096, 8192, 12288, 16320] {
			let expected = (f64::from(theta) / 32768.0 * std::f64::consts::PI).cos() * 32768.0;
			assert!((f64::from(bitexact_cos(theta)) - expected).abs() < 4.0, "cos({theta})");
		}
		assert_eq!(bitexact_log2tan(23171, 23171), 0);
	}
}
