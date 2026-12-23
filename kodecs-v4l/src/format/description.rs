use bitflags::bitflags;
use std::iter::FusedIterator;
use std::{fmt, io, mem};

use crate::buffer::Type;
use crate::enumerate::entries;
use crate::format::FourCC;
use crate::sys::*;

bitflags! {
	/// Properties of an enumerated format (`V4L2_FMT_FLAG_*`); unknown bits from
	/// a newer kernel are kept.
	#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
	pub struct Flags : u32 {
		/// The format is compressed, such as MJPEG or H.264
		const COMPRESSED            = 0x0001;
		/// Software emulates the format rather than the hardware producing it
		const EMULATED              = 0x0002;
		/// A decoder accepts this compressed stream in buffers not split at frame boundaries
		const CONTINUOUS_BITSTREAM  = 0x0004;
		/// A compressed stream whose resolution may change midstream
		const DYN_RESOLUTION        = 0x0008;
	}
}

impl From<u32> for Flags {
	fn from(flags: u32) -> Self {
		Self::from_bits_retain(flags)
	}
}

impl From<Flags> for u32 {
	fn from(flags: Flags) -> Self {
		flags.bits()
	}
}

impl fmt::Display for Flags {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		fmt::Debug::fmt(self, f)
	}
}

#[derive(Debug)]
/// A format the driver offers, from [`Device::formats`](crate::Device::formats).
pub struct Description {
	/// Position in the driver's format list
	pub index: u32,
	/// The queue's buffer type, a [`Type`] as its `u32`
	pub typ: u32,
	/// Properties of the format
	pub flags: Flags,
	/// The driver's human-readable name for the format
	pub description: String,
	/// The pixel format code to request with [`Format::new`](crate::Format::new)
	pub fourcc: FourCC,
}

impl fmt::Display for Description {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		writeln!(f, "index       : {}", self.index)?;
		writeln!(f, "type:       : {}", self.typ)?;
		writeln!(f, "flags:      : {}", self.flags)?;
		writeln!(f, "description : {}", self.description)?;
		writeln!(f, "fourcc      : {}", self.fourcc)?;
		Ok(())
	}
}

impl Description {
	fn from_raw(desc: v4l2_fmtdesc) -> Self {
		Self {
			index: desc.index,
			typ: desc.type_,
			flags: Flags::from(desc.flags),
			description: crate::c_string(&desc.description),
			fourcc: FourCC::from(desc.pixelformat),
		}
	}
}

/// Lists the `buf_type` queue's formats through `ioctl`, which issues
/// `VIDIOC_ENUM_FMT` on its argument.
pub(crate) fn list(
	buf_type: Type,
	mut ioctl: impl FnMut(&mut v4l2_fmtdesc) -> io::Result<()>,
) -> impl FusedIterator<Item = io::Result<Description>> {
	entries(move |index| {
		let mut desc = v4l2_fmtdesc {
			index,
			type_: buf_type as u32,
			// SAFETY: `v4l2_fmtdesc` is integers, valid as zeros.
			..unsafe { mem::zeroed() }
		};
		ioctl(&mut desc)?;
		Ok(Description::from_raw(desc))
	})
}
