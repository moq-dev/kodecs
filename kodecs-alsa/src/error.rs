use libc::{c_char, c_int};
use std::{ffi::CStr, fmt};

/// A runtime loading, argument, or ALSA operation error.
#[derive(Debug)]
pub enum Error {
	Load(crate::LoadError),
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
impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			Self::Load(e) => Some(e),
			Self::Alsa(..) => None,
		}
	}
}

macro_rules! acheck {
    ($f:ident ( $($arg:expr),* )) => {{
        crate::loader::api().map_err(Error::from).and_then(|api| {
            let r = unsafe { api.$f($($arg),*) };
            if r < 0 { Err(Error::new(stringify!($f), -r as i32)) } else { Ok(r) }
        })
    }}
}

pub(crate) fn from_code(func: &'static str, r: i32) -> Result<i32> {
	if r < 0 { Err(Error::new(func, -r)) } else { Ok(r) }
}

pub(crate) unsafe fn from_const<'a>(func: &'static str, p: *const c_char) -> Result<&'a str> {
	if p.is_null() {
		return Err(Error::new(func, libc::ENOENT));
	}
	unsafe { CStr::from_ptr(p) }
		.to_str()
		.map_err(|_| Error::new(func, libc::EILSEQ))
}

pub(crate) fn from_alloc(func: &'static str, p: *mut c_char) -> Result<String> {
	let value = unsafe { from_const(func, p) }.map(str::to_owned);
	unsafe { libc::free(p.cast()) };
	value
}
