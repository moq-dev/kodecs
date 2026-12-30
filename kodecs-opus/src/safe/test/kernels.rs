use crate::api::{cos_norm, float2int, float2int16, floor_int_case, gemm, pitch_xcorr, place_pulses, pvq_search};
use crate::safe::{Application, Channels, Encoder, SampleRate, Signal, noise};

fn bits(v: &[f32]) -> Vec<u32> {
	v.iter().map(|v| v.to_bits()).collect()
}

#[test]
fn lane_kernels_match_scalar() {
	pitch_xcorr_matches_inner_products();
	place_pulses_matches_scan_in_order();
	pvq_search_matches_libopus();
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

			let mut got_iy = vec![0i32; n];
			let got_yy = place_pulses(&x, &mut got_iy, k);
			assert_eq!(got_yy.to_bits(), yy.to_bits(), "n {n} k {k}");
			assert_eq!(got_iy, iy, "n {n} k {k}");
		}
	}
}

/// libopus's scalar `op_pvq_search_c`, giving the codeword and its energy.
fn op_pvq_search(x: &[f32], k: i32) -> (Vec<i32>, f32) {
	let n = x.len();
	let sizes: Vec<f32> = x.iter().map(|x| x.abs()).collect();
	let (mut sizes, mut y, mut iy) = (sizes, vec![0.0f32; n], vec![0i32; n]);
	let (mut xy, mut yy, mut left) = (0.0f32, 0.0f32, k);
	if k > (n >> 1) as i32 {
		let mut sum = sizes.iter().fold(0.0, |sum, x| sum + x);
		if !(sum > 1e-15 && sum < 64.0) {
			sizes.fill(0.0);
			sizes[0] = 1.0;
			sum = 1.0;
		}
		let rcp = (k as f32 + 0.8) * (1.0 / sum);
		for j in 0..n {
			iy[j] = (rcp * sizes[j]).floor() as i32;
			y[j] = iy[j] as f32;
			yy += y[j] * y[j];
			xy += sizes[j] * y[j];
			y[j] *= 2.0;
			left -= iy[j];
		}
	}
	if left > n as i32 + 3 {
		let tmp = left as f32;
		yy += tmp * tmp;
		yy += tmp * y[0];
		iy[0] += left;
		left = 0;
	}
	for _ in 0..left {
		yy += 1.0;
		let rxy = xy + sizes[0];
		let (mut best, mut best_num, mut best_den) = (0, rxy * rxy, yy + y[0]);
		for j in 1..n {
			let (rxy, den) = (xy + sizes[j], yy + y[j]);
			if best_den * (rxy * rxy) > den * best_num {
				(best, best_num, best_den) = (j, rxy * rxy, den);
			}
		}
		xy += sizes[best];
		yy += y[best];
		y[best] += 2.0;
		iy[best] += 1;
	}
	for (iy, x) in iy.iter_mut().zip(x) {
		if *x < 0.0 {
			*iy = -*iy;
		}
	}
	(iy, yy)
}

/// Searching without branches picks the pulses that libopus's scan does, from any input: signed zeros, subnormals, ties
/// and near ties, silence, and numbers that overflow or aren't finite.
fn pvq_search_matches_libopus() {
	let odd = [
		0.0,
		-0.0,
		f32::from_bits(1),
		-f32::from_bits(1),
		1.0,
		-1.0,
		1.0 + f32::EPSILON,
		-1023.0,
		1024.0,
		1e19,
		f32::MAX,
		f32::INFINITY,
		f32::NEG_INFINITY,
		f32::NAN,
		-f32::NAN,
	];
	let mut rng = 0x9e37_79b9u32;
	for round in 0..40u32 {
		for n in [2, 3, 4, 7, 8, 9, 16, 22, 44, 64, 65, 88, 176] {
			let mut x = noise(n, round * 1000 + n as u32 + 1);
			// Every other round has a unit norm, as the codec's bands do.
			let norm = x.iter().map(|x| x * x).sum::<f32>().sqrt();
			match round % 5 {
				0 => x.iter_mut().for_each(|x| *x /= norm),
				// Coarse steps tie often.
				1 => x.iter_mut().for_each(|x| *x = (*x * 3.0).round() * 0.1),
				// Within a few roundings of each other.
				2 => x
					.iter_mut()
					.for_each(|x| *x = 0.3f32.copysign(*x) + *x * 4.0 * f32::EPSILON),
				3 => x.iter_mut().for_each(|x| *x *= 1e-20),
				_ => {}
			}
			let clean = x.clone();
			for value in std::iter::once(None).chain(odd.map(Some)) {
				x.copy_from_slice(&clean);
				if let Some(value) = value {
					rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
					x[(rng >> 16) as usize % n] = value;
				}
				for k in [1, 2, n / 2, n / 2 + 1, n + 5] {
					let (expected, expected_yy) = op_pvq_search(&x, k as i32);
					let mut got = vec![7i32; n];
					let got_yy = pvq_search(&x, &mut got, k);
					assert_eq!(got, expected, "n {n} k {k} round {round} with {value:?}");
					assert_eq!(got_yy.to_bits(), expected_yy.to_bits(), "n {n} k {k} round {round}");
				}
			}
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
