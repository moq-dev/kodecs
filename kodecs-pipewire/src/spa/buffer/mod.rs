// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

pub mod meta;

use std::{convert::TryFrom, fmt::Debug, os::fd::RawFd};

#[derive(Copy, Clone, PartialEq, Eq)]
pub struct DataType(crate::spa::sys::spa_data_type);

#[allow(non_upper_case_globals, reason = "pipewire-rs API names")]
impl DataType {
	pub const Invalid: Self = Self(crate::spa::sys::SPA_DATA_Invalid);
	/// Pointer to memory, the data field in struct [`Data`] is set.
	pub const MemPtr: Self = Self(crate::spa::sys::SPA_DATA_MemPtr);
	/// Generic fd, `mmap` to get to memory
	pub const MemFd: Self = Self(crate::spa::sys::SPA_DATA_MemFd);
	/// Fd to `dmabuf` memory
	pub const DmaBuf: Self = Self(crate::spa::sys::SPA_DATA_DmaBuf);
	/// Memory is identified with an id
	pub const MemId: Self = Self(crate::spa::sys::SPA_DATA_MemId);

	pub fn from_raw(raw: crate::spa::sys::spa_data_type) -> Self {
		Self(raw)
	}

	pub fn as_raw(&self) -> crate::spa::sys::spa_data_type {
		self.0
	}
}

impl std::fmt::Debug for DataType {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let name = format!(
			"DataType::{}",
			match *self {
				Self::Invalid => "Invalid",
				Self::MemPtr => "MemPtr",
				Self::MemFd => "MemFd",
				Self::DmaBuf => "DmaBuf",
				Self::MemId => "MemId",
				_ => "Unknown",
			}
		);
		f.write_str(&name)
	}
}

bitflags::bitflags! {
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct DataFlags: u32 {
		/// Data is readable
		const READABLE = 1<<0;
		/// Data is writable
		const WRITABLE = 1<<1;
		/// Data pointer can be changed
		const DYNAMIC = 1<<2;
		const READWRITE = Self::READABLE.bits() | Self::WRITABLE.bits();
	}
}

#[repr(transparent)]
pub struct Data(crate::spa::sys::spa_data);

impl Data {
	pub fn as_raw(&self) -> &crate::spa::sys::spa_data {
		&self.0
	}

	pub fn type_(&self) -> DataType {
		DataType::from_raw(self.0.type_)
	}

	pub fn flags(&self) -> DataFlags {
		DataFlags::from_bits_retain(self.0.flags)
	}

	pub fn fd(&self) -> RawFd {
		// We don't have a reliable way of checking if the fd is invalid or uninitialized, so we just return it as a RawFd.
		// The client side will need to use unsafe if they want to manipulate the file descriptor.
		self.0.fd as RawFd
	}

	/// Borrow the mapped bytes of a readable plane.
	pub fn data(&self) -> Option<&[u8]> {
		if self.0.data.is_null() || !self.flags().contains(DataFlags::READABLE) {
			return None;
		}
		Some(unsafe { std::slice::from_raw_parts(self.0.data.cast(), self.0.maxsize as usize) })
	}

	/// Mutably borrow the mapped bytes of a writable plane.
	pub fn data_mut(&mut self) -> Option<&mut [u8]> {
		if self.0.data.is_null() || !self.flags().contains(DataFlags::WRITABLE) {
			None
		} else {
			unsafe {
				Some(std::slice::from_raw_parts_mut(
					self.0.data as *mut u8,
					usize::try_from(self.0.maxsize).unwrap(),
				))
			}
		}
	}

	pub fn chunk(&self) -> &Chunk {
		assert_ne!(self.0.chunk, std::ptr::null_mut());
		unsafe {
			let chunk: *const crate::spa::sys::spa_chunk = self.0.chunk;
			&*(chunk as *const Chunk)
		}
	}

	pub fn chunk_mut(&mut self) -> &mut Chunk {
		assert_ne!(self.0.chunk, std::ptr::null_mut());
		unsafe {
			let chunk: *mut crate::spa::sys::spa_chunk = self.0.chunk;
			&mut *(chunk as *mut Chunk)
		}
	}
}

impl Debug for Data {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Data")
			.field("type", &self.type_())
			.field("flags", &self.flags())
			.field("fd", &self.fd())
			.field("data", &self.0.data) // Only print the pointer here, as we don't want to print a (potentially very big) slice.
			.field("chunk", &self.chunk())
			.finish()
	}
}

bitflags::bitflags! {
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ChunkFlags: i32 {
		/// Chunk data is corrupted in some way
		const CORRUPTED = 1<<0;
	}
}

#[repr(transparent)]
pub struct Chunk(crate::spa::sys::spa_chunk);

impl Chunk {
	pub fn as_raw(&self) -> &crate::spa::sys::spa_chunk {
		&self.0
	}

	pub fn size(&self) -> u32 {
		self.0.size
	}

	pub fn size_mut(&mut self) -> &mut u32 {
		&mut self.0.size
	}

	pub fn offset(&self) -> u32 {
		self.0.offset
	}

	pub fn offset_mut(&mut self) -> &mut u32 {
		&mut self.0.offset
	}

	pub fn stride(&self) -> i32 {
		self.0.stride
	}

	pub fn stride_mut(&mut self) -> &mut i32 {
		&mut self.0.stride
	}

	pub fn flags(&self) -> ChunkFlags {
		ChunkFlags::from_bits_retain(self.0.flags)
	}
}

impl Debug for Chunk {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Chunk")
			.field("offset", &self.offset())
			.field("size", &self.size())
			.field("stride", &self.stride())
			.field("flags", &self.flags())
			.finish()
	}
}

/// The SPA buffer owned by a dequeued PipeWire buffer.
#[repr(transparent)]
pub struct Buffer(crate::spa::sys::spa_buffer);

impl Buffer {
	/// # Safety
	/// The buffer and its plane, chunk, mapping, and metadata allocations must
	/// be valid for their advertised lengths and exclusively borrowed for the returned lifetime.
	/// Mappings and metadata exposed as slices must be initialized. Writable planes must be
	/// exclusively writable for the duration of the borrow.
	pub unsafe fn from_raw<'a>(raw: *mut crate::spa::sys::spa_buffer) -> &'a mut Self {
		unsafe { &mut *raw.cast() }
	}

	pub fn datas_mut(&mut self) -> &mut [Data] {
		if self.0.n_datas == 0 {
			return &mut [];
		}
		unsafe { std::slice::from_raw_parts_mut(self.0.datas.cast(), self.0.n_datas as usize) }
	}

	/// The payload of the first metadata record with the requested SPA type.
	pub fn metadata(&self, kind: u32) -> Option<&[u8]> {
		if self.0.n_metas == 0 {
			return None;
		}
		let records = unsafe { std::slice::from_raw_parts(self.0.metas, self.0.n_metas as usize) };
		let meta = records.iter().find(|m| m.type_ == kind)?;
		if meta.size == 0 {
			return Some(&[]);
		}
		if meta.data.is_null() {
			return None;
		}
		Some(unsafe { std::slice::from_raw_parts(meta.data.cast(), meta.size as usize) })
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::spa::sys::spa_data;

	#[test]
	fn mapped_access_follows_plane_permissions() {
		let mut bytes = [11u8, 22];
		let mut plane = Data(spa_data {
			type_: DataType::MemPtr.as_raw(),
			flags: DataFlags::READABLE.bits(),
			fd: -1,
			mapoffset: 0,
			maxsize: 2,
			data: bytes.as_mut_ptr().cast(),
			chunk: std::ptr::null_mut(),
		});
		assert_eq!(plane.data(), Some([11, 22].as_slice()));
		assert!(plane.data_mut().is_none());
		plane.0.flags = DataFlags::WRITABLE.bits();
		assert!(plane.data().is_none());
		plane.data_mut().unwrap()[1] = 33;
		plane.0.flags = DataFlags::READWRITE.bits();
		assert_eq!(plane.data(), Some([11, 33].as_slice()));
		plane.0.data = std::ptr::null_mut();
		assert!(plane.data().is_none());
		assert!(plane.data_mut().is_none());
	}
}
