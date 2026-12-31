//! The comb filter against Rattle's interpreter, on music and on any floats at all, with slices too short for it too.

use crate::api::{Tapset, Window, comb, fade, filter, filter_in_place, filter_into};

struct Hash(u64);

impl Hash {
	fn add(&mut self, value: u64) {
		self.0 = (self.0 ^ value).wrapping_mul(0x100000001b3).rotate_left(5);
	}

	fn samples(&mut self, samples: &[f32]) {
		for sample in samples {
			// Which NaN it is may differ from run to run.
			self.add(if sample.is_nan() { 1 } else { sample.to_bits().into() });
		}
	}
}

/// The hash of what both filters give on a case: flags, each filter's tapset, period and gain, the position, the
/// length, and samples to repeat.
fn answer(case: &[u8]) -> u64 {
	let (header, bytes) = case.split_at(15);
	let word = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
	let gain = |at: usize| f32::from_bits(u32::from(word(at)) << 16);
	let has = |flag: u8| header[0] & flag != 0;
	let tapset = |at: usize| {
		[Tapset::Wide, Tapset::Middle, Tapset::Narrow]
			.get(usize::from(header[at]))
			.copied()
	};
	let (Some(old), Some(new)) = (tapset(1), tapset(2)) else {
		return 1;
	};
	let old = filter(word(3).into(), gain(11), old);
	let new = filter(word(5).into(), gain(13), new);
	let (at, n) = (usize::from(word(7)), usize::from(word(9)));

	let weights: [f32; 120] = std::array::from_fn(|i| (i + 1) as f32 / 121.0);
	let window = has(1).then(|| Window::try_from(&weights[..]).unwrap());
	let Some(comb) = comb(fade(old, new, window), at, n) else {
		return 3;
	};

	let samples: Vec<f32> = if has(2) {
		let (pairs, _) = bytes.as_chunks();
		pairs
			.iter()
			.map(|&pair| f32::from(i16::from_le_bytes(pair)) / 32768.0)
			.collect()
	} else {
		let (words, _) = bytes.as_chunks();
		words.iter().map(|&word| f32::from_le_bytes(word)).collect()
	};
	let count = at + n - usize::from(has(4));
	let mut buf: Vec<f32> = samples.iter().copied().cycle().take(count).collect();
	let mut out = vec![7.0; if has(8) { n - 1 } else { n + 1 }];
	let mut hash = Hash(0);
	hash.add(filter_into(&buf, comb, &mut out).is_ok().into());
	hash.samples(&out);
	hash.add(filter_in_place(&mut buf, comb).is_ok().into());
	hash.samples(&buf);
	hash.0
}

#[test]
fn comb_matches_interpreter() {
	let cases = include_str!("comb.txt").lines();
	assert_eq!(cases.clone().count(), 43);
	for line in cases {
		// snek tags the cases that are quick enough for Miri.
		if cfg!(miri) && !line.ends_with(" miri") {
			continue;
		}
		let mut fields = line.split_whitespace();
		assert_eq!(fields.next(), Some("comb_cases"));
		let hex = fields.next().unwrap();
		let input = (0..hex.len())
			.step_by(2)
			.map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
			.collect::<Vec<_>>();
		assert_eq!(answer(&input).to_string(), fields.next().unwrap(), "{line}");
	}
}
