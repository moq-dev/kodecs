/// The unsafe system calls.
mod api;
pub use api::*;

/// The V4L2 ioctl request codes, each named and typed as in `videodev2.h`.
pub mod vidioc;
