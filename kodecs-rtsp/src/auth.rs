//! Own credential storage on the side that can issue volatile writes.
use crate::api::{self, Error};
use std::{
	fmt,
	sync::atomic::{Ordering, compiler_fence},
};
use volatile::Volatile;

#[derive(Clone)]
pub(crate) struct Secret(pub(crate) Vec<u8>);

impl Secret {
	// Reserve before copying anything. Length never shrinks while we own a secret.
	pub(crate) fn buffer(len: usize) -> Result<Self, Error> {
		let mut bytes = Vec::new();
		bytes.try_reserve_exact(len).map_err(|_| Error::OutOfMemory)?;
		if bytes.capacity() != len {
			return Err(Error::OutOfMemory);
		}
		bytes.resize(len, 0);
		Ok(Self(bytes))
	}

	fn copy(value: &str) -> Result<Self, Error> {
		let mut result = Self::buffer(value.len())?;
		result.0.copy_from_slice(value.as_bytes());
		Ok(result)
	}
}

impl Drop for Secret {
	fn drop(&mut self) {
		for byte in &mut self.0 {
			Volatile::new(byte).write(0);
		}
		compiler_fence(Ordering::SeqCst);
	}
}

/// Username, password and fresh caller-generated client nonce for one connection.
#[derive(Clone)]
pub struct Credentials {
	username: Secret,
	password: Secret,
	cnonce: Secret,
}

impl fmt::Debug for Credentials {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Credentials([redacted])")
	}
}

impl Credentials {
	/// Supply an unpredictable, nonempty client nonce. The username may not contain a colon.
	pub fn new(username: &str, password: &str, cnonce: &str) -> Result<Self, Error> {
		if username.contains(':')
			|| cnonce.is_empty()
			|| [username, password, cnonce]
				.iter()
				.any(|s| s.chars().any(char::is_control))
		{
			return Err(Error::Challenge);
		}
		Ok(Self {
			username: Secret::copy(username)?,
			password: Secret::copy(password)?,
			cnonce: Secret::copy(cnonce)?,
		})
	}

	pub(crate) fn login(&self) -> api::Login<'_> {
		api::Login {
			user: &self.username.0,
			password: &self.password.0,
			cnonce: &self.cnonce.0,
		}
	}
}
