use std::io;

use crate::format::Format;
use crate::video::capture::Parameters as CaptureParameters;

/// Format and parameter negotiation on a capture queue ([`Type::VideoCapture`](crate::buffer::Type::VideoCapture)).
pub trait Capture {
	/// Returns the format currently in use.
	fn format(&self) -> io::Result<Format>;

	/// Requests a capture format and returns the one the driver applied.
	///
	/// The driver adjusts an unsupported request to the closest format it
	/// supports rather than failing, so check the result. Most drivers refuse
	/// (`EBUSY`) while a stream has buffers allocated, so set the format before
	/// [`Stream::with_buffers`](crate::io::mmap::Stream::with_buffers).
	fn set_format(&self, fmt: &Format) -> io::Result<Format>;

	/// Returns the parameters currently in use.
	fn params(&self) -> io::Result<CaptureParameters>;

	/// Requests capture parameters and returns those the driver applied, read
	/// back after setting.
	fn set_params(&self, params: &CaptureParameters) -> io::Result<CaptureParameters>;
}
