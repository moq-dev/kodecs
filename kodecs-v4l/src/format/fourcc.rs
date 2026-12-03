use std::{fmt, str};

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
/// Four character code representing a pixelformat
pub struct FourCC {
	pub repr: [u8; 4],
}

impl FourCC {
	/// Returns a pixelformat as four character code
	///
	/// # Arguments
	///
	/// * `repr` - Four characters as raw bytes
	///
	/// # Example
	///
	/// ```
	/// use kodecs_v4l::format::FourCC;
	/// let fourcc = FourCC::new(b"YUYV");
	/// ```
	pub fn new(repr: &[u8; 4]) -> FourCC {
		FourCC { repr: *repr }
	}
}

impl fmt::Display for FourCC {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let string = str::from_utf8(&self.repr);
		if let Ok(string) = string {
			write!(f, "{}", string)?;
		}
		Ok(())
	}
}

impl From<u32> for FourCC {
	fn from(code: u32) -> Self {
		FourCC::new(&code.to_le_bytes())
	}
}

impl From<FourCC> for u32 {
	fn from(fourcc: FourCC) -> Self {
		Self::from_le_bytes(fourcc.repr)
	}
}
