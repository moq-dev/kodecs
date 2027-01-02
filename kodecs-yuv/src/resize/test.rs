use super::*;

#[test]
fn ladder_stays_vectorized() {
	for (w, h, width, height) in [
		(1920, 1080, 1280, 720),
		(1920, 1080, 640, 360),
		(1920, 1080, 426, 240),
		(1920, 1080, 960, 1080),
		(3840, 2160, 480, 270),
		(3840, 2160, 426, 240),
		(3840, 2160, 240, 136),
		(1280, 720, 16, 10),
	] {
		let src = Size { width: w, height: h };
		let dst = Size { width, height };
		for filter in [Filter::Bilinear, Filter::CatmullRom] {
			let scaler = YuvScaler::new(src, dst, filter).unwrap();
			// The 16x10 cubic windows exceed the Q14 error budget.
			let vectorized = height != 10 || filter == Filter::Bilinear;
			let (full, half) = scaler.0.orders();
			for order in [full, half] {
				assert_eq!(order == api::Order::Bands, vectorized, "{src:?} to {dst:?} {filter:?}");
			}
		}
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
	for filter in [Filter::Bilinear, Filter::CatmullRom] {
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
