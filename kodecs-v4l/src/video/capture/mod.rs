/// Capture streaming parameters such as the frame interval.
pub mod parameters;
pub use parameters::Parameters;

use std::{io, mem};

use crate::buffer::Type;
use crate::device::Device;
use crate::format::Format;
use crate::sys::*;
use crate::v4l2;
use crate::video::traits::Capture;

impl Capture for Device {
	fn format(&self) -> io::Result<Format> {
		// SAFETY: all-zero is a valid `v4l2_format` (its pointers null), G_FMT
		// reads and writes one, and for a capture type it fills `pix`.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = Type::VideoCapture as u32;
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_G_FMT, (&raw mut fmt).cast())?;
			Ok(fmt.fmt.pix.into())
		}
	}

	fn set_format(&self, format: &Format) -> io::Result<Format> {
		// SAFETY: as in `format`, with S_FMT.
		unsafe {
			let mut fmt: v4l2_format = mem::zeroed();
			fmt.type_ = Type::VideoCapture as u32;
			fmt.fmt.pix = (*format).into();
			v4l2::ioctl(self.handle.fd(), v4l2::vidioc::VIDIOC_S_FMT, (&raw mut fmt).cast())?;
			Ok(fmt.fmt.pix.into())
		}
	}

	fn params(&self) -> io::Result<Parameters> {
		// SAFETY: `v4l2_streamparm` is integers, valid as zeros; G_PARM reads
		// and writes one, and for a capture type it fills `capture`.
		unsafe {
			let mut v4l2_params = v4l2_streamparm {
				type_: Type::VideoCapture as u32,
				..mem::zeroed()
			};
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_G_PARM,
				&mut v4l2_params as *mut _ as *mut std::os::raw::c_void,
			)?;

			Ok(Parameters::from(v4l2_params.parm.capture))
		}
	}

	fn set_params(&self, params: &Parameters) -> io::Result<Parameters> {
		// SAFETY: as in `params`, with S_PARM. Zeroing first initializes the
		// union bytes past `capture`, which the kernel copies in too.
		unsafe {
			let mut v4l2_params = v4l2_streamparm {
				type_: Type::VideoCapture as u32,
				..mem::zeroed()
			};
			v4l2_params.parm.capture = (*params).into();
			v4l2::ioctl(
				self.handle.fd(),
				v4l2::vidioc::VIDIOC_S_PARM,
				&mut v4l2_params as *mut _ as *mut std::os::raw::c_void,
			)?;
		}

		self.params()
	}
}

#[cfg(test)]
mod test;
