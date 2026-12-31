//! A signal whose bands are as far apart as they get, for the tests of the encoder here and against FFmpeg.

/// Near silence, and then a tone at the limit for samples that starts in the last short windows of a frame. The bands of
/// the first group and the next one's want scalefactors that are further apart than a single step can say.
pub fn after_quiet() -> Vec<f32> {
	const ONSET: usize = 8 * 1024 - 63;
	(0..10 * 1024)
		.map(|i| {
			let tone = |lines: f64| (lines * std::f64::consts::PI / 1024.0 * i as f64).sin();
			let quiet = 2f64.powi(-17) * tone(180.0) + 2f64.powi(-14) * tone(491.0);
			let loud = if i >= ONSET { 65535.0 * tone(27.0) } else { 0.0 };
			(quiet + loud) as f32
		})
		.collect()
}
