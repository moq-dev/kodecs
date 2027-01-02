use super::*;
use api::Order::{Bands, Horizontal, Vertical};

#[test]
fn ladder_stays_vectorized_within_the_q14_budget() {
	for (w, h, width, height) in [
		(1920, 1080, 1280, 720),
		(1920, 1080, 640, 360),
		(1920, 1080, 426, 240),
		(1920, 1080, 960, 1080),
		(3840, 2160, 480, 270),
		(3840, 2160, 426, 240),
		(3840, 2160, 240, 136),
		(1280, 720, 16, 10),
		(1280, 720, 320, 180),
		(1280, 720, 640, 360),
		(320, 180, 1280, 720),
		(3840, 2160, 320, 180),
	] {
		let src = Size { width: w, height: h };
		let dst = Size { width, height };
		for filter in crate::test::reference::FILTERS {
			let scaler = YuvScaler::new(src, dst, filter).unwrap();
			// Wide reductions can exhaust Q14's error budget. The thumbnail's chroma
			// plane clips the Lanczos3 footprint, changing the cheaper line order.
			let expected = match (height, filter) {
				(10, Filter::Lanczos3) => (Horizontal, Vertical),
				(10, Filter::CatmullRom | Filter::Mitchell) | (136, Filter::Lanczos3) => (Horizontal, Horizontal),
				_ => (Bands, Bands),
			};
			assert_eq!(scaler.0.orders(), expected, "{src:?} to {dst:?} {filter:?}");
		}
	}
}

/// Both kernels cover all 48 input columns. Increasing the vertical taps
/// from four to six makes horizontal-first cheaper than the SIMD bands.
#[test]
fn radius_changes_the_cheaper_order() {
	let src = Size { width: 48, height: 7 };
	let dst = Size { width: 2, height: 16 };
	for (filter, taps, expected) in [(Filter::Mitchell, 4, Bands), (Filter::Lanczos3, 6, Horizontal)] {
		assert_eq!(api::count_taps(48, 2, filter), 48);
		assert_eq!(api::count_taps(7, 16, filter), taps);
		let bands = 4 * 2 * 16 * taps + 2 * 2 * 48;
		let horizontal = 2 * 7 * 48 + 2 * 16 * taps;
		let vertical = 48 * 16 * taps + 2 * 16 * 48;
		assert!(vertical > horizontal);
		assert_eq!(bands < horizontal, expected == Bands);
		assert_eq!(PackedScaler::new(src, dst, filter).unwrap().0.order(), expected);
	}
}

#[test]
fn refused_scratch_growth_keeps_scaler_usable() {
	let size = Size { width: 32, height: 2 };
	let mut scaler = PackedScaler::new(size, size, Filter::Bilinear).unwrap();
	let pixels = std::array::from_fn::<_, 192, _>(|i| i as u8);
	let scale = |scaler: &mut PackedScaler| {
		let mut out = [0; 192];
		scaler
			.scale(
				Plane {
					data: &pixels,
					stride: 96,
				},
				Plane {
					data: &mut out,
					stride: 96,
				},
				Packed::Rgb,
			)
			.unwrap();
		assert_eq!(pixels, out);
	};
	scale(&mut scaler);
	for (sums, bytes) in [(usize::MAX, 0), (1, usize::MAX)] {
		assert_eq!(api::scratch_case(&mut scaler.0, sums, bytes), Err(Error::Memory));
		scale(&mut scaler);
	}
	scale(&mut scaler.clone());
}

#[test]
fn extreme_aspects_choose_the_short_line() {
	let wide = Size {
		width: 65536,
		height: 1,
	};
	let tall = Size {
		width: 1,
		height: 65536,
	};
	for filter in crate::test::reference::FILTERS {
		assert_eq!(
			PackedScaler::new(wide, tall, filter).unwrap().0.order(),
			api::Order::Horizontal
		);
		assert_eq!(
			PackedScaler::new(tall, wide, filter).unwrap().0.order(),
			api::Order::Vertical
		);
	}
}
