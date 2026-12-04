//! Objective quality of decoded frames against their source, and the Bjøntegaard delta rate
//! between two encoders' rate and quality curves.
//!
//! VMAF, the third measure the benchmarks report, needs libvmaf, which `kodecs-h264-reference`
//! loads.

use crate::source::Frame;

/// A stream's quality against its source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quality {
	/// PSNR in dB over the whole sequence, Y, Cb, and Cr weighted 6:1:1, as the JCT-VC's common
	/// test conditions weight them; 100 dB where every sample matches.
	pub psnr: f64,
	/// SSIM of luma, from 0 to 1, the mean over every frame of its 8x8 windows, 4 pixels apart,
	/// as x264 computes it.
	pub ssim: f64,
}

impl Quality {
	/// SSIM in dB, `-10 log10(1 - ssim)`, which spreads the values near 1 a curve fit needs apart.
	pub fn ssim_db(&self) -> f64 {
		-10.0 * (1.0 - self.ssim).max(1e-10).log10()
	}
}

/// The quality of `decoded` against `source`, frame by frame.
///
/// # Panics
///
/// When the two hold different numbers of frames or frames of different sizes.
pub fn quality(source: &[Frame], decoded: &[Frame]) -> Quality {
	assert_eq!(
		source.len(),
		decoded.len(),
		"a quality needs a decoded frame for each source frame"
	);
	assert!(!source.is_empty(), "a quality needs frames");
	let mut sse = [0u64; 3];
	let mut samples = [0usize; 3];
	let mut ssim = 0.0;
	for (a, b) in source.iter().zip(decoded) {
		assert_eq!((a.width, a.height), (b.width, b.height), "frames of different sizes");
		for plane in 0..3 {
			let (a, b) = (a.plane(plane), b.plane(plane));
			sse[plane] += a
				.iter()
				.zip(b)
				.map(|(&a, &b)| (i32::from(a) - i32::from(b)).pow(2) as u64)
				.sum::<u64>();
			samples[plane] += a.len();
		}
		ssim += ssim_plane(a.plane(0), b.plane(0), a.width, a.height);
	}
	let psnr = |plane: usize| {
		let mse = sse[plane] as f64 / samples[plane] as f64;
		(10.0 * (255.0 * 255.0 / mse).log10()).min(100.0)
	};
	Quality {
		psnr: (6.0 * psnr(0) + psnr(1) + psnr(2)) / 8.0,
		ssim: ssim / source.len() as f64,
	}
}

/// The mean SSIM of a plane's 8x8 windows, 4 samples apart.
fn ssim_plane(a: &[u8], b: &[u8], width: usize, height: usize) -> f64 {
	const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
	const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);
	const N: f64 = 64.0;
	if width < 8 || height < 8 {
		// Too small for a window; only identical planes are alike.
		return if a == b { 1.0 } else { 0.0 };
	}
	let (mut total, mut windows) = (0.0, 0usize);
	for y in (0..=height - 8).step_by(4) {
		for x in (0..=width - 8).step_by(4) {
			let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0u64, 0u64, 0u64, 0u64, 0u64);
			for row in y..y + 8 {
				let at = row * width + x;
				for (&pa, &pb) in a[at..at + 8].iter().zip(&b[at..at + 8]) {
					let (pa, pb) = (u64::from(pa), u64::from(pb));
					sa += pa;
					sb += pb;
					saa += pa * pa;
					sbb += pb * pb;
					sab += pa * pb;
				}
			}
			let (sa, sb) = (sa as f64, sb as f64);
			let (mean_a, mean_b) = (sa / N, sb / N);
			let var_a = (saa as f64 - sa * sa / N) / (N - 1.0);
			let var_b = (sbb as f64 - sb * sb / N) / (N - 1.0);
			let covar = (sab as f64 - sa * sb / N) / (N - 1.0);
			total += (2.0 * mean_a * mean_b + C1) * (2.0 * covar + C2)
				/ ((mean_a * mean_a + mean_b * mean_b + C1) * (var_a + var_b + C2));
			windows += 1;
		}
	}
	total / windows as f64
}

/// One encode on a rate and quality curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
	/// Its size, in any unit both curves share, such as bits per second.
	pub rate: f64,
	/// Its quality, in a unit closer to linear in log rate than not, such as dB.
	pub quality: f64,
}

/// The Bjøntegaard delta rate of `test` against `anchor`: the mean change in rate at equal
/// quality over the qualities both curves cover, as a fraction, so -0.1 spends 10% fewer bits
/// than the anchor.
///
/// Interpolates each curve's log rate in quality with a monotone piecewise cubic (Fritsch and
/// Carlson's), rather than VCEG-M33's least-squares cubic, which overshoots where a measure
/// saturates, as VMAF does near 100. Each curve keeps only its efficient points: one that another
/// matches or beats in quality for no more bits is never worth choosing, as an encoder whose
/// keyframe alone overshoots the lowest bitrates gives. `None` when a curve keeps fewer than two
/// points or the curves cover no quality in common.
pub fn bd_rate(anchor: &[Point], test: &[Point]) -> Option<f64> {
	let anchor = Curve::new(anchor)?;
	let test = Curve::new(test)?;
	let lo = anchor.x[0].max(test.x[0]);
	let hi = anchor.x[anchor.x.len() - 1].min(test.x[test.x.len() - 1]);
	if lo >= hi {
		return None;
	}
	let delta = (test.integral(lo, hi) - anchor.integral(lo, hi)) / (hi - lo);
	Some(delta.exp() - 1.0)
}

/// Log rate as a monotone piecewise cubic Hermite interpolant in quality.
struct Curve {
	/// Qualities, rising.
	x: Vec<f64>,
	/// Log rates, rising.
	y: Vec<f64>,
	/// The interpolant's slope at each point.
	slope: Vec<f64>,
}

impl Curve {
	fn new(points: &[Point]) -> Option<Self> {
		if points
			.iter()
			.any(|p| !p.quality.is_finite() || !(p.rate.is_finite() && p.rate > 0.0))
		{
			return None;
		}
		// By rate, the best quality first among equal rates, keeping each point better than all
		// before it: both then rise from point to point.
		let mut sorted = points.to_vec();
		sorted.sort_by(|a, b| a.rate.total_cmp(&b.rate).then(b.quality.total_cmp(&a.quality)));
		let (mut x, mut y) = (Vec::new(), Vec::new());
		for point in sorted {
			if x.last().is_none_or(|&best| point.quality > best) {
				x.push(point.quality);
				y.push(point.rate.ln());
			}
		}
		let n = x.len();
		if n < 2 {
			return None;
		}
		let h: Vec<f64> = x.windows(2).map(|w| w[1] - w[0]).collect();
		let delta: Vec<f64> = (0..n - 1).map(|k| (y[k + 1] - y[k]) / h[k]).collect();
		let mut slope = vec![delta[0]; n];
		if n > 2 {
			// Every secant is positive, so each interior slope is their weighted harmonic mean.
			for k in 1..n - 1 {
				let (w1, w2) = (2.0 * h[k] + h[k - 1], h[k] + 2.0 * h[k - 1]);
				slope[k] = (w1 + w2) / (w1 / delta[k - 1] + w2 / delta[k]);
			}
			// The ends take a three-point estimate, kept from leaving the curve monotone.
			let end = |h0: f64, h1: f64, d0: f64, d1: f64| {
				let slope = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
				slope.clamp(0.0, 3.0 * d0)
			};
			slope[0] = end(h[0], h[1], delta[0], delta[1]);
			slope[n - 1] = end(h[n - 2], h[n - 3], delta[n - 2], delta[n - 3]);
		}
		Some(Self { x, y, slope })
	}

	/// The integral of the interpolant from `lo` to `hi`, both within its qualities.
	fn integral(&self, lo: f64, hi: f64) -> f64 {
		let mut total = 0.0;
		for k in 0..self.x.len() - 1 {
			let (x0, x1) = (self.x[k], self.x[k + 1]);
			let (a, b) = (lo.max(x0), hi.min(x1));
			if a >= b {
				continue;
			}
			let h = x1 - x0;
			let delta = (self.y[k + 1] - self.y[k]) / h;
			let (d0, d1) = (self.slope[k], self.slope[k + 1]);
			// The segment as y0 + d0 t + c2 t² + c3 t³ in t = x - x0, integrated term by term.
			let c2 = (3.0 * delta - 2.0 * d0 - d1) / h;
			let c3 = (d0 + d1 - 2.0 * delta) / (h * h);
			let antiderivative = |t: f64| {
				let t2 = t * t;
				self.y[k] * t + d0 * t2 / 2.0 + c2 * t2 * t / 3.0 + c3 * t2 * t2 / 4.0
			};
			total += antiderivative(b - x0) - antiderivative(a - x0);
		}
		total
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn curve(scale: f64) -> Vec<Point> {
		// A plausible encoder: quality grows with log rate, a little less at the top.
		[1.0e6, 2.0e6, 3.5e6, 6.0e6]
			.into_iter()
			.map(|rate: f64| {
				let log = (rate / 1.0e6).ln();
				Point {
					rate: rate * scale,
					quality: 30.0 + 4.0 * log - 0.3 * log * log,
				}
			})
			.collect()
	}

	#[test]
	fn bd_rate_of_scaled_rates() {
		let anchor = curve(1.0);
		assert!(bd_rate(&anchor, &anchor).unwrap().abs() < 1e-9);
		let cheaper = bd_rate(&anchor, &curve(0.9)).unwrap();
		assert!((cheaper + 0.1).abs() < 1e-9, "{cheaper}");
		let dearer = bd_rate(&anchor, &curve(1.25)).unwrap();
		assert!((dearer - 0.25).abs() < 1e-9, "{dearer}");
	}

	/// Two encoders' VMAF on a camera clip, the second worse at every rate, whose saturation near
	/// 100 sends a least-squares cubic far past the points.
	#[test]
	fn bd_rate_of_saturating_curves() {
		let points = |rungs: [(f64, f64); 4]| rungs.map(|(rate, quality)| Point { rate, quality });
		let anchor = points([(2072.0, 86.72), (3597.0, 96.6), (6192.0, 99.18), (10063.0, 99.66)]);
		let worse = points([(2054.0, 76.14), (3563.0, 90.17), (6171.0, 97.42), (10046.0, 99.25)]);
		let rate = bd_rate(&anchor, &worse).unwrap();
		assert!(rate > 0.0 && rate < 1.0, "{rate}");
	}

	#[test]
	fn bd_rate_skips_inefficient_points() {
		let anchor = curve(1.0);
		let test = curve(0.9);
		let want = bd_rate(&anchor, &test).unwrap();
		// More bits than the second point for less quality, and as many as the third for less.
		let mut padded = test.clone();
		padded.push(Point {
			rate: test[1].rate * 1.1,
			quality: test[1].quality - 0.5,
		});
		padded.push(Point {
			rate: test[2].rate,
			quality: test[2].quality - 0.1,
		});
		assert!((bd_rate(&anchor, &padded).unwrap() - want).abs() < 1e-12);
	}

	#[test]
	fn bd_rate_needs_overlap_and_points() {
		let anchor = curve(1.0);
		let mut apart = anchor.clone();
		for point in &mut apart {
			point.quality += 100.0;
		}
		assert_eq!(bd_rate(&anchor, &apart), None);
		assert_eq!(bd_rate(&anchor, &anchor[..1]), None);
		let mut same_rate = anchor.clone();
		for point in &mut same_rate {
			point.rate = 1.0e6;
		}
		assert_eq!(bd_rate(&anchor, &same_rate), None);
		let mut flat = anchor.clone();
		for point in &mut flat {
			point.quality = 33.0;
		}
		assert_eq!(bd_rate(&anchor, &flat), None);
	}

	fn frame(width: usize, height: usize, sample: impl Fn(usize, usize) -> u8) -> Frame {
		let mut data = Vec::new();
		for (w, h) in [(width, height), (width / 2, height / 2), (width / 2, height / 2)] {
			for y in 0..h {
				data.extend((0..w).map(|x| sample(x, y)));
			}
		}
		Frame { width, height, data }
	}

	#[test]
	fn quality_of_known_errors() {
		let a = frame(16, 16, |x, y| (x * 5 + y * 3) as u8);
		let same = quality(std::slice::from_ref(&a), std::slice::from_ref(&a));
		assert_eq!(same.psnr, 100.0);
		assert!((same.ssim - 1.0).abs() < 1e-12);

		// Every sample off by 2: an MSE of 4 in every plane.
		let b = frame(16, 16, |x, y| (x * 5 + y * 3) as u8 + 2);
		let off = quality(std::slice::from_ref(&a), &[b]);
		let want = 10.0 * (255.0f64 * 255.0 / 4.0).log10();
		assert!((off.psnr - want).abs() < 1e-9, "{}", off.psnr);
		// A uniform shift keeps structure, so SSIM stays near 1, but below.
		assert!(off.ssim < 1.0 && off.ssim > 0.99, "{}", off.ssim);

		let noise = frame(16, 16, |x, y| ((x * 97 + y * 89) % 251) as u8);
		assert!(quality(&[a], &[noise]).ssim < 0.5);
	}
}
