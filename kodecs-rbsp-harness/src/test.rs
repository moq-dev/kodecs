use crate::{cases::start_code_cases, find, simd::allow_avx2};

mod bits;
mod engine;
mod units;

/// The runtime's switch is process-wide. Keep both suites in this one test so they
/// cannot race. The baseline is SSE2 on x86-64 and NEON on ARM64.
#[test]
fn start_codes() {
	assert!(!allow_avx2(false));
	interpreter_cases();
	random_buffers();

	// Restore automatic dispatch. The runtime checks for both AVX2 and FMA.
	let avx2 = allow_avx2(true);
	#[cfg(all(
		target_arch = "x86_64",
		target_feature = "sse2",
		not(all(target_feature = "avx2", target_feature = "fma")),
		not(mir2rs_scalar)
	))]
	assert_eq!(
		avx2,
		is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")
	);
	if avx2 {
		interpreter_cases();
		random_buffers();
	}
}

fn interpreter_cases() {
	let cases = include_str!("../../rattle/rbsp/mir/cases.txt");
	let mut compared = 0;
	for (index, line) in cases.lines().enumerate() {
		// snek tags the cases that are quick enough for Miri.
		if cfg!(miri) && !line.ends_with(" miri") {
			continue;
		}
		// The empty buffer has an empty hex field between two spaces.
		let fields: Vec<_> = line.split(' ').collect();
		let (hex, expected) = match fields.as_slice() {
			["start_code_cases", hex, expected] | ["start_code_cases", hex, expected, "miri"] => (*hex, *expected),
			_ => panic!("unexpected record on line {}", index + 1),
		};
		let bytes: Box<[u8]> = (0..hex.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
			.collect();
		assert_eq!(
			start_code_cases(&bytes),
			expected.parse::<u64>().unwrap(),
			"line {}",
			index + 1
		);
		compared += 1;
	}
	assert_eq!(compared, if cfg!(miri) { 6 } else { 85 });
}

/// SplitMix64.
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
		let mut it = self.0;
		it = (it ^ (it >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
		it = (it ^ (it >> 27)).wrapping_mul(0x94d049bb133111eb);
		it ^ (it >> 31)
	}

	fn below(&mut self, end: u64) -> u64 {
		self.next() % end
	}
}

/// Fewer under Miri.
fn rounds(count: usize) -> usize {
	if cfg!(miri) { 8 } else { count }
}

/// Up to `most` bytes, from only those that escapes are about to any. A box ends where they do, for a sanitizer.
fn bytes(random: &mut Random, round: usize, most: u64) -> Box<[u8]> {
	let kinds: &[u8] = [&[0, 3][..], &[0, 0, 1, 3, 0x80], &[0, 0, 0, 1, 2, 3, 4, 0xff], &[]][round % 4];
	(0..random.below(most + 1))
		.map(|_| match kinds {
			[] => random.next() as u8,
			kinds => kinds[random.below(kinds.len() as u64) as usize],
		})
		.collect()
}

fn random_buffers() {
	let mut random = Random(1);
	for round in 0..if cfg!(miri) { 100 } else { 100_000 } {
		// From only 0 and 1, where codes are common, to bytes where they are rare.
		let kinds = [2, 3, 8, 256][round % 4];
		// In a block of its own, so that a sanitizer sees a read past the end.
		let bytes: Box<[u8]> = (0..random.below(200)).map(|_| random.below(kinds) as u8).collect();
		let expected = bytes.windows(3).position(|it| it == [0, 0, 1]);
		assert_eq!(find(&bytes), expected, "{bytes:x?}");
	}
}
