//! Replay the fuzzers on stable with fixed edge cases and saved regressions.
#![forbid(unsafe_code)]
use kodecs_aec_harness::{aec_cancel, aec_limiter, aec_ns_agc2, aec_resample};

#[test]
fn replay() {
	for (name, run) in [
		("aec_limiter", aec_limiter as fn(&[u8])),
		("aec_resample", aec_resample),
		("aec_ns_agc2", aec_ns_agc2),
	] {
		run(&[]);
		for rate in 0..3 {
			for sample in [
				0.0,
				0.9,
				1.0,
				-3.0,
				f32::MAX,
				f32::MIN,
				f32::NAN,
				f32::INFINITY,
				f32::NEG_INFINITY,
			] {
				let mut bytes = vec![rate];
				bytes.extend_from_slice(&sample.to_le_bytes());
				run(&bytes);
			}
		}
		let path = std::path::Path::new("../kodecs-aec/fuzz/regressions").join(name);
		if path.try_exists().unwrap() {
			for entry in path.read_dir().unwrap() {
				run(&std::fs::read(entry.unwrap().path()).unwrap());
			}
		}
	}
}

/// Every setter value and mismatched pair of planes, at each rate.
#[test]
fn replay_settings() {
	for rate in 0..3_u8 {
		for sample in [0.1_f32, 65536.0] {
			let mut data = vec![rate];
			for i in 0..160 * (usize::from(rate) + 1) {
				data.extend_from_slice(&if i % 7 < 3 { sample } else { -sample }.to_le_bytes());
			}
			data.extend((0..100_u8).map(|i| ((i % 32) << 2) | (i % 4)));
			aec_ns_agc2(&data);
		}
	}
}

#[test]
fn replay_cancel() {
	aec_cancel(&[]);
	// Each kind of sample for ten frames, with each pace of render, in all formats.
	for formats in 0..9 {
		let mut data = vec![formats, formats % 4];
		for step in 0..80_u8 {
			data.push((step / 10) << 3 | [1, 1, 1, 2, 0, 1, 3, 0, 0, 1][usize::from(step % 10)]);
		}
		aec_cancel(&data);
	}
	// All stages on and off, with every setter value and wrong shape among loud, clipping and silent frames.
	for stages in 0..32_u8 {
		let mut data = vec![stages % 9, (stages << 2) | (stages % 4)];
		for step in 0..72_u8 {
			let kind = [2, 4, 1, 5][usize::from(step / 18)];
			data.push((1 + step % 3) << 6 | kind << 3 | 1);
			// A plain frame, whose bits are also what the action before it takes.
			data.push(([2, 4, 1, 5][usize::from(step / 18)] << 3) | (step / 3 % 8));
		}
		aec_cancel(&data);
	}
	// Bits that are NaN, infinite or out of range.
	for bits in [0x7fc0_0000_u32, 0x7f80_0000, 0xff80_0000, 0x4780_0001, 0x7f7f_ffff] {
		let mut data = vec![0, 3, 1];
		data.extend_from_slice(&bits.to_le_bytes().repeat(200));
		aec_cancel(&data);
	}
	let path = std::path::Path::new("../kodecs-aec/fuzz/regressions/aec_cancel");
	if path.try_exists().unwrap() {
		for entry in path.read_dir().unwrap() {
			aec_cancel(&std::fs::read(entry.unwrap().path()).unwrap());
		}
	}
}
