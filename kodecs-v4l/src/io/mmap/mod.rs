use std::mem;

use crate::buffer::Type;
use crate::memory::Memory;
use crate::sys::v4l2_buffer;

pub(crate) mod arena;

pub mod stream;
pub use stream::{Stopped, Stream, StreamState, Streaming};

pub(crate) fn buffer_desc(buf_type: Type) -> v4l2_buffer {
	v4l2_buffer {
		type_: buf_type as u32,
		memory: Memory::Mmap as u32,
		..unsafe { mem::zeroed() }
	}
}
