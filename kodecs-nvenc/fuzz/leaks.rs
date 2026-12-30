//! Turns LeakSanitizer off. After a failed call the driver may still use its memory, so the crate leaks
//! that on purpose, and the bodies fail such calls. They count what each input leaves behind themselves.

/// LeakSanitizer asks this before every check.
#[unsafe(no_mangle)]
extern "C" fn __lsan_is_turned_off() -> i32 {
	1
}
