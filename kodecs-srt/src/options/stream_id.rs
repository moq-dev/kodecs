use std::{
	convert::TryFrom,
	error::Error,
	fmt::{Debug, Display, Formatter},
	io::{self, ErrorKind},
	ops::Deref,
	str::FromStr,
	string::FromUtf8Error,
};

// SRTO_STREAMID
/// Caller-supplied UTF-8 stream name, limited to 512 bytes. The listener receives it
/// from [`crate::Incoming::stream_id`] and may parse it as a
/// [`crate::access::AccessControlList`].
///
/// It can carry credentials, so `Debug` hides it. `Display` shows it.
#[derive(Clone, Eq, PartialEq)]
pub struct StreamId(String);

impl Debug for StreamId {
	fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
		f.write_str("StreamId([redacted])")
	}
}

impl Deref for StreamId {
	type Target = String;

	fn deref(&self) -> &Self::Target {
		&self.0
	}
}

/// Why a caller's stream identifier could not be constructed.
///
/// `Debug` hides the bytes it was given.
#[derive(Clone, Eq, PartialEq)]
#[non_exhaustive]
pub enum StreamIdError {
	/// The supplied bytes are invalid UTF-8.
	FromUtf8(FromUtf8Error),
	/// The supplied byte count exceeds 512.
	Length(usize),
}

impl Debug for StreamIdError {
	fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
		match self {
			// Its own `Debug` prints the bytes.
			Self::FromUtf8(error) => f.debug_tuple("FromUtf8").field(&error.utf8_error()).finish(),
			Self::Length(len) => f.debug_tuple("Length").field(len).finish(),
		}
	}
}

impl Display for StreamIdError {
	fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
		use StreamIdError::*;
		match self {
			FromUtf8(error) => Display::fmt(error, f),
			Length(len) => write!(f, "StreamId value length of {len} exceeded the limit of 512 bytes"),
		}
	}
}

impl Error for StreamIdError {}

impl From<StreamIdError> for io::Error {
	fn from(error: StreamIdError) -> Self {
		io::Error::new(ErrorKind::InvalidInput, error)
	}
}

impl TryFrom<Vec<u8>> for StreamId {
	type Error = StreamIdError;

	fn try_from(value: Vec<u8>) -> Result<Self, Self::Error> {
		if !crate::api::stream_id_fits(value.len()) {
			return Err(StreamIdError::Length(value.len()));
		}
		let stream_id = String::from_utf8(value).map_err(StreamIdError::FromUtf8)?;
		Ok(StreamId(stream_id))
	}
}

impl TryFrom<String> for StreamId {
	type Error = StreamIdError;

	fn try_from(value: String) -> Result<Self, Self::Error> {
		if !crate::api::stream_id_fits(value.len()) {
			return Err(StreamIdError::Length(value.len()));
		}
		Ok(StreamId(value))
	}
}

impl FromStr for StreamId {
	type Err = StreamIdError;

	fn from_str(s: &str) -> Result<Self, Self::Err> {
		Self::try_from(s.to_string())
	}
}

impl Display for StreamId {
	fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.0)
	}
}
