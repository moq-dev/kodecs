use crate::api::{
	Checkpoint, SignalType, SilkEncoder, SilkEncoderControl, SilkPrefill as Prefill, fixed_case, silk_encoder,
};
use crate::safe::heap_array;

/// A xorshift generator, so that sessions are reproducible.
struct Rng(u32);

impl Rng {
	fn next(&mut self) -> u32 {
		self.0 ^= self.0 << 13;
		self.0 ^= self.0 >> 17;
		self.0 ^= self.0 << 5;
		self.0
	}

	fn below(&mut self, n: u32) -> u32 {
		(self.next() >> 4) % n
	}

	fn pick<T: Copy>(&mut self, of: &[T]) -> T {
		of[self.below(of.len() as u32) as usize]
	}
}

/// FNV-1a.
struct Hash(u64);

impl Hash {
	fn add(&mut self, bytes: &[u8]) {
		for &byte in bytes {
			self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
		}
	}
}

/// The control of an encoder at `api_sample_rate`, before its first packet.
fn control(channels: usize, api_sample_rate: i32, complexity: i32) -> SilkEncoderControl {
	SilkEncoderControl {
		api_channels: channels,
		internal_channels: channels,
		api_sample_rate,
		max_internal_sample_rate: 16000,
		min_internal_sample_rate: 8000,
		desired_internal_sample_rate: 16000,
		payload_size_ms: 20,
		bit_rate: 25000,
		packet_loss_percentage: 0,
		complexity,
		lbrr_coded: false,
		use_dtx: false,
		use_cbr: false,
		max_bits: 0,
		to_mono: false,
		opus_can_switch: false,
		reduced_dependency: false,
		internal_sample_rate: 0,
		allow_bandwidth_switch: false,
		in_wb_mode_without_variable_lp: false,
		stereo_width_q14: 0,
		switch_ready: false,
		signal_type: SignalType::Inactive,
		offset: 0,
	}
}

/// Encodes 24 packets of silence, noise, and voice-like pulses under random controls, hashing what comes out and
/// counting the packets of each signal type.
fn session(seed: u32, complexity: i32, hash: &mut Hash, signal_types: &mut [usize; 3]) {
	let mut rng = Rng(seed.wrapping_mul(2_654_435_761) | 1);
	let channels = 1 + rng.below(2) as usize;
	let api_hz = rng.pick(&[8000, 12000, 16000, 24000, 48000]);
	let mut encoder: Box<[SilkEncoder; 1]> = heap_array(silk_encoder).unwrap();
	let encoder = &mut encoder[0];
	let mut control = control(channels, api_hz, complexity);
	let (mut voiced, mut loud, mut period) = (true, 0.3f32, 80.0f32);
	let mut phase = 0.0f32;
	for packet in 0..24 {
		if packet == 0 || rng.below(4) == 0 {
			control.payload_size_ms = rng.pick(&[10, 20, 20, 40, 60]);
			control.bit_rate = rng.pick(&[6000, 9000, 12000, 16000, 24000, 40000, 80000]);
			control.desired_internal_sample_rate = rng.pick(&[8000, 12000, 16000, 16000]);
			control.packet_loss_percentage = rng.pick(&[0, 0, 5, 20, 60]);
			control.lbrr_coded = rng.below(2) == 0;
			control.use_dtx = rng.below(2) == 0;
			control.use_cbr = rng.below(3) == 0;
			control.reduced_dependency = rng.below(8) == 0;
			control.internal_channels = if channels == 2 && rng.below(3) == 0 {
				1
			} else {
				channels
			};
			control.to_mono = channels == 2 && rng.below(6) == 0;
		}
		control.opus_can_switch = control.switch_ready && rng.below(2) == 0;
		let bytes = control.bit_rate * control.payload_size_ms / 8000;
		control.max_bits = match rng.below(4) {
			0 => bytes * 8,
			1 => bytes * 5,
			_ => 1275 * 8,
		};
		let prefill = match rng.below(20) {
			0 => Prefill::Reset,
			1 => Prefill::KeepLowPass,
			_ => Prefill::None,
		};
		if rng.below(5) == 0 {
			voiced = rng.below(3) > 0;
			loud = rng.pick(&[0.0, 0.0005, 0.02, 0.3, 0.9, 1.5]);
			period = 40.0 + rng.below(100) as f32;
		}

		let coded = prefill == Prefill::None;
		let ms = if coded { control.payload_size_ms } else { 10 };
		let mut pcm = Vec::new();
		for _ in 0..ms * api_hz / 1000 {
			phase += 1.0 / (period * api_hz as f32 / 8000.0);
			phase -= phase.floor();
			let noise = rng.below(1 << 16) as f32 / 32768.0 - 1.0;
			let base = if voiced {
				let pulse = (1.0 - phase) * (1.0 - phase) * (1.0 - phase);
				pulse * pulse * 2.0 - 0.3 + 0.03 * noise
			} else {
				noise * 0.5
			};
			pcm.push(loud * base);
			if channels == 2 {
				pcm.push(loud * (base * 0.6 + 0.02 * noise));
			}
		}

		let mut buf = [0u8; 1275];
		let mut range = Checkpoint::new(buf.len());
		let bytes = encoder
			.encode(
				&mut control,
				&pcm,
				coded.then_some(&mut range),
				&mut buf,
				prefill,
				rng.below(4) != 0,
			)
			.ok()
			.unwrap();
		signal_types[control.signal_type as usize] += 1;
		hash.add(&(bytes as u32).to_le_bytes());
		hash.add(&range.range().to_le_bytes());
		hash.add(&control.internal_sample_rate.to_le_bytes());
		hash.add(&control.stereo_width_q14.to_le_bytes());
		hash.add(&encoder.variable_hp_smth1_q15().to_le_bytes());
		hash.add(&[
			control.offset as u8,
			control.switch_ready.into(),
			control.allow_bandwidth_switch.into(),
			control.in_wb_mode_without_variable_lp.into(),
			encoder.in_dtx().into(),
		]);
		if coded {
			range.finish(&mut buf).unwrap();
			hash.add(&buf);
		}
	}
}

/// The Opus layer always encodes at complexity 10, where the harness compares it with libopus. These hashes pin each
/// complexity that has its own settings, on every target, to the handwritten port that this encoder replaced: both gave
/// the same bits in 32,000 sessions like these.
pub(super) fn every_complexity_is_pinned() {
	let expected = [
		(0, 0x1de45cfb0c8538fc),
		(1, 0xbdbdfb3f9f7eaf29),
		(2, 0xe3817b6665853161),
		(3, 0x845ff25a2007b36c),
		(5, 0x4753b8268ddfc98e),
		(7, 0x7de0ee11eac88c09),
		(10, 0xef78072c314f61d8),
	];
	let mut signal_types = [0; 3];
	let actual = [0, 1, 2, 3, 5, 7, 10].map(|complexity| {
		let mut hash = Hash(0xcbf2_9ce4_8422_2325);
		for seed in 1..=6 {
			session(seed, complexity, &mut hash, &mut signal_types);
		}
		(complexity, hash.0)
	});
	assert!(signal_types.iter().all(|&packets| packets > 100), "{signal_types:?}");
	assert_eq!(actual[..], expected[..], "{actual:#x?}");
}

/// Operands at and around every edge that 32-bit arithmetic has.
const EDGES: [i32; 15] = [
	i32::MIN,
	i32::MIN + 1,
	-(1 << 30),
	-65_536,
	-32_769,
	-32_768,
	-1,
	0,
	1,
	32_767,
	32_768,
	65_536,
	1 << 30,
	i32::MAX - 1,
	i32::MAX,
];

/// `value >> shift`, rounding half up.
fn round(value: i32, shift: i32) -> i32 {
	((i64::from(value) + (1 << (shift - 1))) >> shift) as i32
}

/// The exact helpers, by their number in [`fixed_case`], defined in 64 bits.
fn exact(helper: u8, a: i32, b: i32, c: i32) -> i32 {
	let (wide_a, wide_b) = (i64::from(a), i64::from(b));
	let (low_b, low_c, high_c) = (i64::from(b as i16), i64::from(c as i16), i64::from(c >> 16));
	let shift = c & 31;
	let clamp = |value: i64| value.clamp(i32::MIN.into(), i32::MAX.into()) as i32;
	match helper {
		0 => ((wide_a * low_b) >> 16) as i32,
		1 => (wide_a + ((wide_b * low_c) >> 16)) as i32,
		2 => ((wide_a * wide_b) >> 16) as i32,
		3 => (wide_a + ((wide_b * i64::from(c)) >> 16)) as i32,
		4 => (i64::from(a as i16) * low_b) as i32,
		5 => (wide_a + low_b * low_c) as i32,
		6 => ((wide_a >> 16) * (wide_b >> 16)) as i32,
		7 => ((wide_a * wide_b) >> 32) as i32,
		8 => (wide_a + ((wide_b * high_c) >> 16)) as i32,
		9 => round(a, shift + 1),
		10 => a.clamp(-32768, 32767),
		// The input saturates, not the result.
		11 => a.clamp(i32::MIN >> shift, i32::MAX >> shift) << shift,
		12 => (wide_a * 196_314_165 + 907_633_515) as i32,
		13 => (0..32).take_while(|bit| (a as u32) << bit >> 31 == 0).count() as i32,
		19 => a.clamp(b.min(c), b.max(c)),
		20 => clamp(wide_a + wide_b),
		// A sum with its sign bit set counts as too large, even if it's negative.
		21 => match (wide_a + wide_b) as i32 {
			sum if sum < 0 => i32::MAX,
			sum => sum,
		},
		_ => unreachable!(),
	}
}

#[test]
fn exact_helpers_match_their_definitions() {
	let check = |a, b, c| {
		for helper in (0..=13).chain(19..=21) {
			assert_eq!(
				fixed_case(helper, a, b, c),
				exact(helper, a, b, c),
				"helper {helper} of {a}, {b}, {c}"
			);
		}
	};
	for a in EDGES {
		for b in EDGES {
			for c in EDGES.into_iter().chain(0..32) {
				check(a, b, c);
			}
		}
	}
	let mut rng = Rng(0x5eed);
	for _ in 0..100_000 {
		// Every magnitude, not only the largest.
		let mut operand = || {
			let shift = rng.below(32);
			(rng.next() as i32) >> shift
		};
		check(operand(), operand(), operand());
	}
}

/// The divisions approximate the exact quotient wherever it fits, `i32::MIN` operands included (as `-i32::MAX`), and
/// saturate a zero divisor.
#[test]
fn divisions_approximate_the_quotient() {
	let div32_varq = |a, b, q| fixed_case(15, a, b, q);
	let inverse32_varq = |b, q| fixed_case(16, b, 0, q);
	let near = |actual: i32, exact: f64, what: String| {
		if exact.abs() < f64::from(i32::MAX) {
			let error = (f64::from(actual) - exact).abs();
			assert!(error <= exact.abs() * 1e-3 + 2.0, "{what}: {actual} vs {exact}");
		}
	};
	for b in EDGES {
		for a in EDGES {
			for q in [0, 13, 16, 21] {
				let actual = div32_varq(a, b, q);
				if b == 0 {
					let saturated = match a.signum() {
						1 => i32::MAX,
						-1 => i32::MIN,
						_ => 0,
					};
					assert_eq!(actual, saturated);
				} else {
					let exact = f64::from(a) * f64::from(1u32 << q) / f64::from(b);
					near(actual, exact, format!("{a} / {b} q{q}"));
				}
			}
		}
		for q in [16, 30, 46, 47] {
			let actual = inverse32_varq(b, q);
			if b == 0 {
				assert_eq!(actual, i32::MAX);
			} else {
				near(actual, (1u64 << q) as f64 / f64::from(b), format!("1 / {b} q{q}"));
			}
		}
	}
}

/// The square root is within 10%, and the logarithm and power nearly exact.
#[test]
fn roots_and_logs_approximate_theirs() {
	for x in (1..31).flat_map(|bits| [1 << bits, (1 << bits) + (1 << bits) / 3, (1 << bits) - 1 + (1 << bits)]) {
		let root = f64::from(x).sqrt();
		if root > 15.0 {
			let actual = f64::from(fixed_case(14, x, 0, 0));
			assert!((actual / root - 1.0).abs() < 0.1, "sqrt {x}: {actual} vs {root}");
		}
		let log = 128.0 * f64::from(x).log2();
		let actual = f64::from(fixed_case(18, x, 0, 0));
		assert!((actual - log).abs() < 3.0, "log2 {x}: {actual} vs {log}");
	}
	for x in 1024..3967 {
		let power = (f64::from(x) / 128.0).exp2();
		let actual = f64::from(fixed_case(17, x, 0, 0));
		assert!((actual / power - 1.0).abs() < 0.01, "2^({x}/128): {actual} vs {power}");
	}
	assert_eq!(fixed_case(14, -1, 0, 0), 0);
	assert_eq!(fixed_case(17, -1, 0, 0), 0);
	assert_eq!(fixed_case(17, 3967, 0, 0), i32::MAX);
}
