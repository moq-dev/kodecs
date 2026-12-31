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

#[test]
fn refused_allocation_is_an_error() {
	let mut buffer = vec![7_u16; 3];
	assert_eq!(resize::grow(&mut buffer, usize::MAX), Err(Error::Memory));
	assert_eq!(buffer, [7; 3]);
}

/// Not with the refused sides in `tests/conversion.rs`, since Miri takes minutes to weigh so many samples.
#[test]
fn longest_sides_are_accepted() {
	let (wide, tall) = (
		Size {
			width: 1 << 16,
			height: 2,
		},
		Size {
			width: 2,
			height: 1 << 16,
		},
	);
	for filter in [Filter::Bilinear, Filter::CatmullRom] {
		assert!(YuvScaler::new(wide, tall, filter).is_ok());
		assert!(YuvScaler::new(tall, wide, filter).is_ok());
	}
}

/// Hold every running sum of the Q14 weights to within a half of the exact one, so none drifts or
/// spikes however many share the 16384, and bound the mass of the negative lobes.
#[test]
fn normalized_weights() {
	let small = (1..=32).flat_map(|src| (1..=32).map(move |dst| (src, dst)));
	for (src, dst) in small.chain([
		(1920, 1280),
		(641, 1920),
		(3840, 16),
		(65536, 1),
		(65536, 14),
		(65537, 3),
	]) {
		for cubic in [false, true] {
			let taps = api::count_taps(src, dst, cubic);
			let mut starts = vec![0; dst];
			let mut table = vec![0_i16; dst * taps];
			api::weigh(src, dst, cubic, taps, &mut starts, &mut table);
			for (at, row) in table.chunks_exact(taps).enumerate() {
				assert_eq!(row.iter().map(|&w| i32::from(w)).sum::<i32>(), 16384);
				let mut exact = Vec::new();
				let mut positive = 0.0;
				let mut negative = 0.0;
				for from in 0..src {
					let d = ((2 * from + 1) * dst).abs_diff((2 * at + 1) * src);
					let t = d as f64 / (2 * src.max(dst)) as f64;
					let weight = if !cubic {
						(1.0 - t).max(0.0)
					} else if t < 1.0 {
						(1.0 - t) * (1.0 + t - 1.5 * t * t)
					} else if t < 2.0 {
						-0.5 * (t - 1.0) * (2.0 - t).powi(2)
					} else {
						0.0
					};
					positive += weight.max(0.0);
					negative -= weight.min(0.0);
					exact.push(weight);
				}
				let scale = 16384.0 / (positive - negative);
				let start = starts[at] as usize;
				let (mut sum, mut exact_sum) = (0, 0.0);
				for (from, weight) in exact.iter().enumerate() {
					let actual = from.checked_sub(start).and_then(|tap| row.get(tap)).map_or(0, |&w| w);
					sum += i32::from(actual);
					exact_sum += weight * scale;
					assert!(
						(f64::from(sum) - exact_sum).abs() < 0.5 + 1e-6,
						"{src} to {dst} at {at}"
					);
					assert!(cubic || actual >= 0);
				}
				// The heaviest sample is one that may round up to the most, and so near the centre.
				let peak = exact.iter().copied().fold(0.0, f64::max) * scale;
				let (heaviest, &most) = row.iter().enumerate().max_by_key(|w| w.1).unwrap();
				assert!((f64::from(most) - peak).abs() < 1.0 + 1e-6);
				assert!(exact[start + heaviest] * scale > f64::from(most) - 1.0 - 1e-6);
				assert!(positive > 3.0 * negative, "{src} to {dst} at {at}");
			}
		}
	}
}
