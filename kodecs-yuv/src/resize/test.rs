use super::*;
use api::Order::{Bands, Horizontal, HorizontalBands, WideBands};

#[test]
fn ladder_stays_vectorized_within_the_q14_budget() {
	for (w, h, width, height) in [
		(1920, 1080, 1280, 720),
		(1920, 1080, 640, 360),
		(1920, 1080, 426, 240),
		(1920, 1080, 960, 1080),
		(1920, 1080, 320, 1080),
		(1920, 1080, 320, 720),
		(1920, 1080, 64, 36),
		(3840, 2160, 480, 270),
		(3840, 2160, 426, 240),
		(3840, 2160, 240, 136),
		(3840, 2160, 160, 90),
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
			// Wide reductions that exhaust Q14 stay vectorized via WideBands.
			// Asymmetric horizontal reductions select HorizontalBands.
			let expected = match (w, h, width, height, filter) {
				(1920, 1080, 960 | 320, 1080 | 720, _) => (HorizontalBands, HorizontalBands),
				(1280, 720, 16, 10, Filter::CatmullRom | Filter::Mitchell | Filter::Lanczos3)
				| (1920, 1080, 64, 36, Filter::CatmullRom | Filter::Mitchell | Filter::Lanczos3)
				| (3840, 2160, 160, 90, Filter::CatmullRom | Filter::Lanczos3)
				| (3840, 2160, 240, 136, Filter::Lanczos3) => (WideBands, WideBands),
				_ => (Bands, Bands),
			};
			assert_eq!(scaler.0.orders(), expected, "{src:?} to {dst:?} {filter:?}");
		}
	}
}

/// Wider filter radii shift the cost balance between vertical bands, horizontal bands,
/// and scalar lines.
#[test]
fn radius_changes_the_cheaper_order() {
	let src = Size { width: 64, height: 17 };
	let dst = Size { width: 2, height: 16 };
	for (filter, expected) in [(Filter::Mitchell, Bands), (Filter::Lanczos3, HorizontalBands)] {
		assert_eq!(PackedScaler::new(src, dst, filter).unwrap().0.order(), expected);
	}
	let narrow_src = Size { width: 48, height: 7 };
	let narrow_dst = Size { width: 1, height: 16 };
	for (filter, expected) in [(Filter::Mitchell, HorizontalBands), (Filter::Lanczos3, Horizontal)] {
		assert_eq!(
			PackedScaler::new(narrow_src, narrow_dst, filter).unwrap().0.order(),
			expected
		);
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
