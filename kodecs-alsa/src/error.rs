use core::ffi::{c_char, c_int};
use std::{ffi::CStr, fmt};

/// A runtime loading, argument, or ALSA operation error.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
	/// libasound could not be loaded; see [`crate::load`].
	Load(crate::LoadError),
	/// An operation failed with a positive errno, named by the failing function.
	///
	/// ALSA reports `EPIPE` for an xrun and `ESTRPIPE` for a suspend, which
	/// [`Stream::recover`](crate::pcm::Stream::recover) handles. The crate reports `EINVAL` for
	/// arguments it rejects and `ENOTSUP` for a value libasound returns that it does not know, among
	/// others.
	Alsa(&'static str, c_int),
}

/// The result of a safe ALSA operation.
pub type Result<T> = std::result::Result<T, Error>;

impl From<crate::LoadError> for Error {
	fn from(e: crate::LoadError) -> Self {
		Self::Load(e)
	}
}
impl Error {
	pub(crate) fn new(func: &'static str, errno: c_int) -> Self {
		Self::Alsa(func, errno)
	}
	pub(crate) fn invalid(func: &'static str) -> Self {
		Self::new(func, libc::EINVAL)
	}
	pub(crate) fn unsupported(func: &'static str) -> Self {
		Self::new(func, libc::ENOTSUP)
	}
}
impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Load(e) => e.fmt(f),
			Self::Alsa(func, errno) => write!(f, "{func}: {}", std::io::Error::from_raw_os_error(*errno)),
		}
	}
}
// Load forwards Display to the LoadError, so it reports no source to avoid printing it twice.
impl std::error::Error for Error {}

macro_rules! acheck {
    ($f:ident ( $($arg:expr),* )) => {{
        crate::loader::api().map_err(Error::from).and_then(|api| {
            let r = unsafe { api.$f($($arg),*) };
            if r < 0 { Err(Error::new(stringify!($f), crate::error::errno(r))) } else { Ok(r) }
        })
    }}
}

/// Call a libasound function that creates an object through its first argument, and take the pointer it
/// wrote. A null pointer on success is `ENOTSUP`, so no wrapper ever owns, uses or frees one.
macro_rules! acreate {
    ($f:ident ( $($arg:expr),* )) => {{
        let mut created = ::core::ptr::null_mut();
        acheck!($f(&mut created $(, $arg)*)).and_then(|_| {
            if created.is_null() { Err(Error::unsupported(stringify!($f))) } else { Ok(created) }
        })
    }}
}

/// The errno for a negative ALSA return value, which is `-errno`.
///
/// `ERANGE` stands in for a value that has no `c_int` errno, such as `MIN`, which cannot be negated.
pub(crate) fn errno(r: impl Into<i64>) -> c_int {
	r.into()
		.checked_neg()
		.and_then(|errno| c_int::try_from(errno).ok())
		.unwrap_or(libc::ERANGE)
}

pub(crate) fn from_code(func: &'static str, r: i32) -> Result<i32> {
	if r < 0 { Err(Error::new(func, errno(r))) } else { Ok(r) }
}

#[cfg(test)]
mod test;

/// Borrow a string libasound owns. Null fails with `ENOENT` and invalid UTF-8 with `EILSEQ`.
///
/// # Safety
///
/// `p` must be null or point to a NUL-terminated string that nothing modifies or frees during `'a`.
pub(crate) unsafe fn from_const<'a>(func: &'static str, p: *const c_char) -> Result<&'a str> {
	if p.is_null() {
		return Err(Error::new(func, libc::ENOENT));
	}
	unsafe { CStr::from_ptr(p) }
		.to_str()
		.map_err(|_| Error::new(func, libc::EILSEQ))
}

/// Copy a string libasound allocated for the caller, then free it, on failure included.
///
/// # Safety
///
/// `p` must be null or an owned, NUL-terminated string from the C allocator, which this call frees:
/// nothing may use it afterwards.
pub(crate) unsafe fn from_alloc(func: &'static str, p: *mut c_char) -> Result<String> {
	let value = unsafe { from_const(func, p) }.map(str::to_owned);
	unsafe { libc::free(p.cast()) };
	value
}
