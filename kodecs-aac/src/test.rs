#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<crate::Decoder>();
	check::<crate::AdtsConfig>();
	check::<crate::AdtsDecoder>();
	check::<crate::Encoder>();
}
