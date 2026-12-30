use crate::api::{cos_norm, float2int, float2int16, floor_int_case, gemm, pitch_xcorr, place_pulses};
use crate::safe::{Application, Channels, Encoder, SampleRate, Signal, noise};

fn bits(v: &[f32]) -> Vec<u32> {
	v.iter().map(|v| v.to_bits()).collect()
}

#[test]
fn lane_kernels_match_scalar() {
	pitch_xcorr_matches_inner_products();
	place_pulses_matches_scan_in_order();
	gemm_sums_inputs_in_order();
	super::silk::every_complexity_is_pinned();
	let packets = celt_packets();
	let mut hash = 0xcbf2_9ce4_8422_2325u64;
	for (packet, range) in packets {
		for byte in packet {
			hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
		}
		hash = (hash ^ u64::from(range)).wrapping_mul(0x100_0000_01b3);
	}
	assert_eq!(hash, 0x4e81708b5e99f311, "CELT packet parity changed");
}

// Feed several periods through the delay search, including frames with history.
fn celt_packets() -> Vec<(Vec<u8>, u32)> {
	let mut encoder = Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Audio).unwrap();
	encoder.set_signal(Signal::Music);
	encoder.set_bitrate(96_000.try_into().unwrap()).unwrap();
	let period = noise(173, 7);
	let mut packet = [0; 1276];
	let mut samples = period.into_iter().cycle();
	(0..8)
		.map(|_| {
			let input: Vec<_> = samples.by_ref().take(480).collect();
			let len = encoder.encode_float(&input, &mut packet).unwrap();
			assert_ne!(packet[0] & 0x80, 0, "expected a CELT packet");
			(packet[..len].to_vec(), encoder.final_range())
		})
		.collect()
}

/// Batched lags correlate bit for bit as one inner product each does, at lag counts that leave
/// each block size a remainder.
fn pitch_xcorr_matches_inner_products() {
	for (len, lags) in [(1, 1), (7, 3), (24, 13), (240, 97), (480, 256)] {
		let x = noise(len, len as u32);
		let y = noise(len + lags, lags as u32);
		let expected: Vec<f32> = (0..lags)
			.map(|lag| x.iter().zip(&y[lag..]).fold(0.0, |sum, (&x, &y)| sum + x * y))
			.collect();
		let mut got = vec![0.0f32; lags];
		pitch_xcorr(&x, &y, &mut got);
		assert_eq!(bits(&got), bits(&expected), "len {len} lags {lags}");
	}
}

/// Testing positions in blocks places pulses bit for bit as libopus's scan in order does, ties
/// included.
fn place_pulses_matches_scan_in_order() {
	for (n, k, seed) in [
		(2, 1, 1),
		(5, 4, 2),
		(8, 8, 3),
		(9, 20, 4),
		(16, 3, 5),
		(64, 5, 6),
		(176, 40, 7),
	] {
		let noisy: Vec<f32> = noise(n, seed).iter().map(|x| x.abs()).collect();
		for x in [noisy, vec![0.25; n]] {
			let bits = |yy: f32, y: &[f32]| (yy.to_bits(), bits(y));
			let (mut y, mut iy) = (vec![0.0f32; n], vec![0i32; n]);
			let (mut xy, mut yy) = (0.0f32, 0.0f32);
			for _ in 0..k {
				yy += 1.0;
				let score = |j: usize| {
					let rxy = xy + x[j];
					(rxy * rxy, yy + y[j])
				};
				let best = (1..n).fold(0, |best, j| {
					let ((num, den), (best_num, best_den)) = (score(j), score(best));
					if best_den * num > den * best_num { j } else { best }
				});
				xy += x[best];
				yy += y[best];
				y[best] += 2.0;
				iy[best] += 1;
			}

			let (mut got_y, mut got_iy) = (vec![0.0f32; n], vec![0i32; n]);
			let got_yy = place_pulses(&x, &mut got_y, &mut got_iy, k);
			assert_eq!(bits(got_yy, &got_y), bits(yy, &y), "n {n} k {k}");
			assert_eq!(got_iy, iy, "n {n} k {k}");
		}
	}
}

/// Looping over inputs sums each output as libopus's loop over outputs does, bit for bit: every
/// output's sum is linear in one input at a time, in order.
fn gemm_sums_inputs_in_order() {
	let x: [f32; 32] = noise(32, 6).try_into().unwrap();
	// Each input alone reveals its row of weights, which are integers.
	let rows: Vec<[f32; 24]> = (0..32)
		.map(|j| gemm([0.0; 24], std::array::from_fn(|i| f32::from(u8::from(i == j)))))
		.collect();
	assert!(rows.iter().flatten().all(|w| w.fract() == 0.0 && w.abs() <= 128.0));
	let mut expected: [f32; 24] = noise(24, 7).try_into().unwrap();
	let got = gemm(expected, x);
	for (i, out) in expected.iter_mut().enumerate() {
		for (row, &x) in rows.iter().zip(&x) {
			*out += row[i] * x;
		}
	}
	assert_eq!(bits(&got), bits(&expected));
}

/// Values around every rounding boundary, the edges of exact representation, and
/// non-finite ones.
fn values() -> Vec<f32> {
	let mut values = vec![
		0.0,
		-0.0,
		f32::INFINITY,
		f32::NEG_INFINITY,
		f32::NAN,
		f32::MAX,
		f32::MIN,
		f32::MIN_POSITIVE,
		8_388_608.0,
		-8_388_608.0,
		2.0 * 8_388_608.0,
		3e9,
		-3e9,
	];
	for whole in -1000..=1000 {
		let whole = whole as f32;
		for offset in [0.0, 0.25, 0.5, 0.75] {
			let value = whole + offset;
			values.extend([value, value.next_up(), value.next_down()]);
		}
	}
	for exponent in 0..32 {
		let power = (exponent as f32).exp2();
		for value in [power, power + 0.5, power - 0.5, power + 1.5] {
			values.extend([value, -value, value.next_up(), value.next_down()]);
		}
	}
	values.extend(noise(100_000, 7).iter().map(|x| x * 1e6));
	values
}

#[test]
fn float2int_rounds_ties_to_even() {
	for value in values() {
		assert_eq!(float2int(value), value.round_ties_even() as i32, "{value:e}");
	}
}

#[test]
fn floor_int_floors() {
	for value in values() {
		assert_eq!(floor_int_case(value), f64::from(value).floor() as i32, "{value:e}");
	}
}

#[test]
fn cos_norm_rounds_as_the_double_cosine() {
	// A prime stride through every value from 0 to 1. All 1,065,353,217 matched once.
	for bits in (0..=1.0f32.to_bits()).step_by(1009) {
		let x = f32::from_bits(bits);
		let expected = (0.5 * std::f64::consts::PI * f64::from(x)).cos() as f32;
		assert_eq!(cos_norm(x).to_bits(), expected.to_bits(), "{x}");
	}
}

/// [`float2int16`] as C's `FLOAT2INT16` defines it, one sample at a time.
fn scalar_float2int16(x: f32) -> i16 {
	(x * 32768.0).round_ties_even() as i16
}

#[test]
fn float2int16_is_exact() {
	let check = |bits: u32| {
		// Each lane has its own value.
		let x = std::array::from_fn(|lane| f32::from_bits(bits ^ (lane as u32) << 31 ^ (lane as u32 >> 1)));
		assert_eq!(float2int16(x), x.map(scalar_float2int16), "{x:?}");
	};
	// Every rounding boundary and integer, past full scale too, with both neighbors.
	for halves in 0..=2 * 32770u32 {
		let bits = (halves as f32 / 65536.0).to_bits();
		for near in [bits.wrapping_sub(1), bits, bits + 1] {
			check(near);
		}
	}
	for special in [f32::INFINITY, f32::NAN, f32::MAX, f32::MIN_POSITIVE, 2.0, 256.0] {
		check(special.to_bits());
	}
	// Every exponent, and mantissas across each. All 4,294,967,296 values matched once.
	let step = if cfg!(miri) { 40_000_003 } else { 4_001 };
	for bits in (0..=u32::MAX).step_by(step) {
		check(bits);
	}
}
