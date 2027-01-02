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
			for plane in [scaler.full, scaler.half] {
				assert_eq!(
					matches!(plane.passes, Passes::Bands { .. }),
					vectorized,
					"{src:?} to {dst:?} {filter:?}"
				);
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
	let scratch = &mut scaler.scratch;
	let sums = scratch.band.len();
	assert_eq!(scratch.bands(sums * 2, usize::MAX), Err(Error::Memory));
	assert_eq!(scratch.band.len(), sums);
	assert_eq!(scratch.on_side.len(), sums);
	scale(&mut scaler);
}
