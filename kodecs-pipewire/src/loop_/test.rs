use super::source_or_errno;
use crate::Error;

// libpipewire's failure path frees a source still linked into the loop (up to at least 1.6.11),
// so destroying the loop after a real failure is use-after-free; drive the mapping directly.
fn null_with_errno(errno: i32) -> Result<std::ptr::NonNull<crate::spa::sys::spa_source>, Error> {
	// SAFETY: __errno_location returns this thread's errno slot, valid for the thread's lifetime.
	unsafe { *libc::__errno_location() = errno };
	source_or_errno(std::ptr::null_mut())
}

/// The errno libpipewire sets when it returns no source reaches the caller.
#[test]
fn null_source_reports_errno() {
	match null_with_errno(libc::EMFILE) {
		Err(Error::SpaError(error)) => assert_eq!(error.raw_os_error(), libc::EMFILE),
		other => panic!("not EMFILE: {other:?}"),
	}
}

/// A NULL source without an errno is still an error, not a zero errno.
#[test]
fn null_source_without_errno_fails() {
	assert!(matches!(null_with_errno(0), Err(Error::CreationFailed)));
}
