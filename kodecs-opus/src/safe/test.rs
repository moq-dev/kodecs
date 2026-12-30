use super::*;

mod comb;
mod kernels;
mod range;
mod silk;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Encoder>();
	check::<Decoder>();
}

#[test]
fn codec_state_stays_small() {
	// Even optimized builds should catch a stereo 20 ms buffer moving back inline.
	const STEREO_FRAME: usize = size_of::<[f32; 2 * 960]>();
	assert!(size_of::<Encoder>() < STEREO_FRAME);
	assert!(size_of::<Decoder>() < STEREO_FRAME);
}
