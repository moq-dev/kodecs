//! [`Error`]: a decoder's failures, by what they cost.

/// Why a [`Decoder`](super::Decoder) failed, by what the failure costs. The
/// [`source`](std::error::Error::source) is the [`crate::Error`] behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
	/// A picture is lost: its slices are damaged or missing, or it predicts from one that was.
	/// The rest of the stream decodes again from its next IDR picture or recovery point at the
	/// latest, so go on feeding it.
	PictureLoss {
		/// The tag the picture would have carried, which may be an earlier unit's.
		tag: u64,
		/// What was wrong with it.
		error: crate::Error,
	},
	/// A unit other than a picture's slice is damaged, such as a parameter set, or the bytes given
	/// as an access unit aren't one.
	/// The slices naming a damaged parameter set fail until the stream sends it again.
	/// With [`OutOfMemory`](crate::Error::OutOfMemory) the unit may be intact, but is lost all the same.
	Stream(crate::Error),
	/// The stream is intact but outside what this decoder takes: its scope, the limits of the level
	/// it declares, or [`max_level`](super::Config::max_level). Nothing decodes until the stream changes.
	Unsupported(crate::Error),
}

impl Error {
	fn cause(&self) -> &crate::Error {
		match self {
			Self::PictureLoss { error, .. } | Self::Stream(error) | Self::Unsupported(error) => error,
		}
	}
}

/// Names the failure, and with `{:#}` its cause too.
impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::PictureLoss { tag, .. } => write!(f, "picture {tag} is lost")?,
			Self::Stream(crate::Error::OutOfMemory) => f.write_str("a unit of the stream is lost")?,
			Self::Stream(_) => f.write_str("the stream is damaged")?,
			Self::Unsupported(_) => f.write_str("the stream is outside the decoder's scope")?,
		}
		if f.alternate() {
			write!(f, ": {}", self.cause())?;
		}
		Ok(())
	}
}

impl std::error::Error for Error {
	fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
		Some(self.cause())
	}
}
