use super::Error;

/// The sample rates supported by the scalar codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum SampleRate {
	Hz8000 = 8_000,
	Hz12000 = 12_000,
	Hz16000 = 16_000,
	Hz24000 = 24_000,
	Hz48000 = 48_000,
}

impl TryFrom<u32> for SampleRate {
	type Error = Error;

	fn try_from(rate: u32) -> Result<Self, Error> {
		match rate {
			8_000 => Ok(Self::Hz8000),
			12_000 => Ok(Self::Hz12000),
			16_000 => Ok(Self::Hz16000),
			24_000 => Ok(Self::Hz24000),
			48_000 => Ok(Self::Hz48000),
			_ => Err(Error::BadArg),
		}
	}
}

/// Which codec or combination of codecs codes a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
	Silk,
	Hybrid,
	Celt,
}

/// The audio bandwidth a frame codes.
/// Declared narrowest first, so comparisons order by width.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bandwidth {
	Narrow,
	Medium,
	Wide,
	SuperWide,
	Full,
}
