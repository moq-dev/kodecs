// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

/// A PipeWire call failure.
#[derive(Debug)]
pub enum Error {
	/// `libpipewire-0.3.so.0` or one of its symbols is unavailable.
	Load(crate::LoadError),
	CreationFailed,
	NoMemory,
	WrongProxyType,
	SpaError(crate::spa::utils::result::Error),
}

impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		match self {
			// Display already prints these, so a chain would repeat them.
			Self::Load(_) => None,
			Self::CreationFailed => None,
			Self::NoMemory => None,
			Self::WrongProxyType => None,
			Self::SpaError(_) => None,
		}
	}
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Load(error) => write!(f, "{error}"),
			Self::CreationFailed => f.write_str("Creation failed"),
			Self::NoMemory => f.write_str("No memory"),
			Self::WrongProxyType => f.write_str("Wrong proxy type"),
			Self::SpaError(error) => write!(f, "{}", error),
		}
	}
}

impl From<crate::spa::utils::result::Error> for Error {
	fn from(value: crate::spa::utils::result::Error) -> Self {
		Self::SpaError(value)
	}
}

impl From<crate::LoadError> for Error {
	fn from(value: crate::LoadError) -> Self {
		Self::Load(value)
	}
}
