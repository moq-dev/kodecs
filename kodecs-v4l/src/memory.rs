use std::fmt;

/// Memory used for buffer exchange
#[rustfmt::skip]
#[repr(u32)]
pub enum Memory {
    Mmap        = 1,
}

impl fmt::Display for Memory {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match *self {
			Memory::Mmap => write!(f, "memory-mapped"),
		}
	}
}
