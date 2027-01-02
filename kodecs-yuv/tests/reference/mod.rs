//! Independent reconstruction equations for the weight and pixel tests.
use super::Filter;

pub const FILTERS: [Filter; 4] = [Filter::Bilinear, Filter::CatmullRom, Filter::Mitchell, Filter::Lanczos3];

pub fn kernel(filter: Filter, t: f64) -> f64 {
	// Mitchell & Netravali, "Reconstruction Filters in Computer Graphics" (1988).
	let (b, c) = match filter {
		Filter::Bilinear => return (1. - t).max(0.),
		Filter::CatmullRom => (0., 0.5),
		Filter::Lanczos3 => {
			let x = std::f64::consts::PI * t;
			return if t == 0. {
				1.
			} else if t < 3. {
				3. * x.sin() * (x / 3.).sin() / x.powi(2)
			} else {
				0.
			};
		}
		_ => {
			assert_eq!(filter, Filter::Mitchell);
			(1. / 3., 1. / 3.)
		}
	};
	if t < 1. {
		((12. - 9. * b - 6. * c) * t.powi(3) + (-18. + 12. * b + 6. * c) * t.powi(2) + 6. - 2. * b) / 6.
	} else if t < 2. {
		((-b - 6. * c) * t.powi(3) + (6. * b + 30. * c) * t.powi(2) + (-12. * b - 48. * c) * t + 8. * b + 24. * c) / 6.
	} else {
		0.
	}
}
