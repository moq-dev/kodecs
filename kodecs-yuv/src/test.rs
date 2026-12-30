use crate::*;

#[path = "../tests/outputs/mod.rs"]
mod outputs;
use outputs::outputs;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<YuvScaler>();
	check::<PackedScaler>();
}

/// The other tests run what the CPU has. Whichever kernels run, nothing else may see a difference.
#[test]
fn both_instruction_sets_agree() {
	let best = outputs();
	assert!(!simd::allow_avx2(false));
	let base = outputs();
	simd::allow_avx2(true);
	assert!(best == base);
}

/// Independently bound the mass of the negative lobes to check the Q14 correction has room.
/// Summing in i32 also catches an overflowing correction to the largest Q14 tap.
#[test]
fn normalized_weights() {
	let small = (1..=32).flat_map(|src| (1..=32).map(move |dst| (src, dst)));
	for (src, dst) in small.chain([(1920, 1280), (641, 1920), (65536, 1), (65537, 3)]) {
		for cubic in [false, true] {
			let taps = api::count_taps(src, dst, cubic);
			let mut starts = vec![0; dst];
			let mut table = vec![0_i16; dst * taps];
			api::weigh(src, dst, cubic, taps, &mut starts, &mut table);
			for (at, row) in table.chunks_exact(taps).enumerate() {
				assert_eq!(row.iter().map(|&w| i32::from(w)).sum::<i32>(), 16384);
				let mut positive = 0.0;
				let mut negative = 0.0;
				for from in 0..src {
					let d = ((2 * from + 1) * dst).abs_diff((2 * at + 1) * src);
					let t = d as f64 / (2 * src.max(dst)) as f64;
					if !cubic {
						positive += (1.0 - t).max(0.0);
					} else if t < 1.0 {
						positive += (1.0 - t) * (1.0 + t - 1.5 * t * t);
					} else if t < 2.0 {
						negative += 0.5 * (t - 1.0) * (2.0 - t).powi(2);
					}
				}
				assert!(positive > 3.0 * negative, "{src} to {dst} at {at}");
			}
		}
	}
}
