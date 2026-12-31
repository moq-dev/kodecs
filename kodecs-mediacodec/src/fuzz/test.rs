use super::*;

/// Seeded inputs for each part of the target, so that it runs on the stable toolchain
/// and under Miri.
#[test]
fn seeded_inputs_hold() {
	let mut seed = 1u32;
	let mut random = || {
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		(seed >> 24) as u8
	};
	for round in 0..if cfg!(miri) { 40 } else { 40_000 } {
		let mut data = vec![round as u8];
		data.extend((0..usize::from(random()) * 4).map(|_| random()));
		mediacodec(&data);
	}
}

/// Annex B streams, which chance does not come up with.
#[test]
fn seeded_access_units_hold() {
	let headers: [&[&[u8]]; 2] = [
		&[&[0x67], &[0x68], &[0x09], &[0x65], &[0x06]],
		&[&[0x40, 1], &[0x42, 1], &[0x44, 1], &[0x46, 1], &[0x26, 1]],
	];
	let mut seed = 1u32;
	let mut random = |below: usize| {
		seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		(seed >> 16) as usize % below
	};
	for round in 0..if cfg!(miri) { 20 } else { 20_000 } {
		let codec = round % 2;
		let mut data = vec![3, codec as u8];
		for _ in 0..1 + random(8) {
			let mut stream = Vec::new();
			for _ in 0..random(6) {
				stream.extend_from_slice(&[0, 0, 0, 1][random(2)..]);
				stream.extend_from_slice(headers[codec][random(5)]);
				stream.extend((0..random(3)).map(|_| [0, 1, 0x80][random(3)]));
			}
			data.extend([random(3) as u8, stream.len() as u8]);
			data.extend(stream);
		}
		mediacodec(&data);
	}
}
