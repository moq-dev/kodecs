use std::io;

use crate::format::{Description as FormatDescription, Format};
use crate::video::capture::Parameters as CaptureParameters;

/// Capture device protocol
pub trait Capture {
	/// Returns a vector of valid formats for this device
	fn enum_formats(&self) -> io::Result<Vec<FormatDescription>>;

	/// Returns the format currently in use
	fn format(&self) -> io::Result<Format>;

	/// Modifies the capture format and returns the actual format
	///
	/// The driver tries to match the format parameters on a best effort basis.
	/// Thus, if the combination of format properties cannot be achieved, the closest possible
	/// settings are used and reported back.
	///
	///
	/// # Arguments
	///
	/// * `fmt` - Desired format
	fn set_format(&self, fmt: &Format) -> io::Result<Format>;

	/// Returns the parameters currently in use
	fn params(&self) -> io::Result<CaptureParameters>;

	/// Modifies the capture parameters and returns the actual parameters
	///
	/// # Arguments
	///
	/// * `params` - Desired parameters
	fn set_params(&self, params: &CaptureParameters) -> io::Result<CaptureParameters>;
}
