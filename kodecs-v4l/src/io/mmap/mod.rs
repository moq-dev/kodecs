use std::mem;

use crate::buffer::Type;
use crate::sys::{v4l2_buffer, v4l2_memory_V4L2_MEMORY_MMAP};

pub(crate) mod arena;

mod stream;
pub use stream::Stream;

pub(crate) fn buffer_desc(buf_type: Type) -> v4l2_buffer {
	v4l2_buffer {
		type_: buf_type as u32,
		memory: v4l2_memory_V4L2_MEMORY_MMAP,
		// SAFETY: `v4l2_buffer` is integers, a null-able pointer union, and a
		// `timeval`, all valid as zeros.
		..unsafe { mem::zeroed() }
	}
}
