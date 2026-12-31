// Copyright The pipewire-rs Contributors.
// SPDX-License-Identifier: MIT

pub mod meta;

use crate::spa::{array_len, slice_len, utils::Region};
use meta::MetaType;
use std::{
	fmt::Debug,
	os::fd::{BorrowedFd, RawFd},
};

/// Backing storage for a buffer plane.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct DataType(crate::spa::sys::spa_data_type);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl DataType {
	/// No valid backing storage.
	pub const Invalid: Self = Self(crate::spa::sys::SPA_DATA_Invalid);
	/// Pointer to memory, the data field in struct [`Data`] is set.
	pub const MemPtr: Self = Self(crate::spa::sys::SPA_DATA_MemPtr);
	/// Generic fd, `mmap` to get to memory
	pub const MemFd: Self = Self(crate::spa::sys::SPA_DATA_MemFd);
	/// Fd to `dmabuf` memory
	pub const DmaBuf: Self = Self(crate::spa::sys::SPA_DATA_DmaBuf);
	/// Memory is identified with an id
	pub const MemId: Self = Self(crate::spa::sys::SPA_DATA_MemId);
	/// Fd to a DRM synchronization object
	pub const SyncObj: Self = Self(crate::spa::sys::SPA_DATA_SyncObj);

	/// Wrap a storage type ID, preserving unknown values.
	pub fn from_raw(raw: u32) -> Self {
		Self(raw)
	}

	/// Return the SPA storage type ID.
	pub fn as_raw(&self) -> u32 {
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
				Self::SyncObj => "SyncObj",
				_ => "Unknown",
			}
		);
		f.write_str(&name)
	}
}

bitflags::bitflags! {
	/// Access and mapping flags for one plane.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct DataFlags: u32 {
		/// Data is readable
		const READABLE = 1<<0;
		/// Data is writable
		const WRITABLE = 1<<1;
		/// Data pointer can be changed
		const DYNAMIC = 1<<2;
		/// Data can be mapped from its descriptor
		const MAPPABLE = 1<<3;
		/// Both readable and writable.
		const READWRITE = Self::READABLE.bits() | Self::WRITABLE.bits();
	}
}

/// One buffer plane, including storage and a separately described valid region.
#[repr(transparent)]
pub struct Data(crate::spa::sys::spa_data);

impl Data {
	/// How this plane is backed.
	pub fn type_(&self) -> DataType {
		DataType::from_raw(self.0.type_)
	}

	/// Access rights and mapping behavior.
	pub fn flags(&self) -> DataFlags {
		DataFlags::from_bits_retain(self.0.flags)
	}

	/// The plane's descriptor, or `None` for a kind that carries none.
	pub fn fd(&self) -> Option<BorrowedFd<'_>> {
		if !matches!(self.type_(), DataType::MemFd | DataType::DmaBuf | DataType::SyncObj) {
			return None;
		}
		let fd = RawFd::try_from(self.0.fd).ok().filter(|&fd| fd >= 0)?;
		// SAFETY: a plane of these kinds holds an open descriptor for as long as its buffer lives.
		Some(unsafe { BorrowedFd::borrow_raw(fd) })
	}

	/// Where the plane starts within its descriptor, in bytes.
	pub fn map_offset(&self) -> u32 {
		self.0.mapoffset
	}

	/// The plane's capacity in bytes.
	pub fn max_size(&self) -> u32 {
		self.0.maxsize
	}

	/// Borrow the entire plane mapping, or `None` if unmapped, unreadable, or larger than the
	/// `isize::MAX` bytes a slice can hold.
	/// Consult [`Self::chunk`] for the valid region within these bytes.
	pub fn data(&self) -> Option<&[u8]> {
		if self.0.data.is_null() || !self.flags().contains(DataFlags::READABLE) {
			return None;
		}
		let len = slice_len::<u8>(self.0.maxsize)?;
		Some(unsafe { std::slice::from_raw_parts(self.0.data.cast(), len) })
	}

	/// The plane's chunk, which says where its valid bytes lie, or `None` when it has none.
	pub fn chunk(&self) -> Option<&Chunk> {
		// SAFETY: a non-null chunk points into the buffer `self` borrows from.
		unsafe { self.0.chunk.cast::<Chunk>().as_ref() }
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
	/// Status of the data in a chunk.
	#[derive(Debug, PartialEq, Eq, Clone, Copy)]
	pub struct ChunkFlags: i32 {
		/// Chunk data is corrupted in some way
		const CORRUPTED = 1<<0;
		/// Chunk data is neutral for its media type, such as silence
		const EMPTY = 1<<1;
	}
}

/// The valid region of a plane. Check offsets and lengths against the mapping before slicing.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Chunk(crate::spa::sys::spa_chunk);

impl Chunk {
	/// Number of valid bytes.
	pub fn size(&self) -> u32 {
		self.0.size
	}

	/// Set the valid byte count through this reference.
	pub fn size_mut(&mut self) -> &mut u32 {
		&mut self.0.size
	}

	/// Start of valid data in bytes, modulo the plane capacity.
	pub fn offset(&self) -> u32 {
		self.0.offset
	}

	/// Edit the byte offset into the plane.
	pub fn offset_mut(&mut self) -> &mut u32 {
		&mut self.0.offset
	}

	/// Signed step in bytes between consecutive rows or samples.
	pub fn stride(&self) -> i32 {
		self.0.stride
	}

	/// Edit the signed stride in bytes.
	pub fn stride_mut(&mut self) -> &mut i32 {
		&mut self.0.stride
	}

	/// Status flags for this region.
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
pub(crate) struct Buffer(crate::spa::sys::spa_buffer);

impl Buffer {
	/// Borrow an existing SPA buffer exclusively without taking ownership.
	///
	/// # Safety
	/// The buffer and its plane, chunk, mapping, and metadata allocations must
	/// be valid for their advertised lengths and exclusively borrowed for the returned lifetime,
	/// and no chunk may overlap a mapping.
	/// A nonnegative descriptor in a plane whose kind carries one must stay open as long.
	/// Mappings and metadata exposed as slices must be initialized. Writable planes must be
	/// exclusively writable for the duration of the borrow.
	pub(crate) unsafe fn from_raw<'a>(raw: *mut crate::spa::sys::spa_buffer) -> &'a mut Self {
		unsafe { &mut *raw.cast() }
	}

	/// The buffer's planes.
	pub fn datas(&self) -> &[Data] {
		if self.0.n_datas == 0 || self.0.datas.is_null() {
			return &[];
		}
		unsafe { std::slice::from_raw_parts(self.0.datas.cast(), array_len::<Data>(self.0.n_datas)) }
	}

	/// Mutably borrow the mapped bytes of writable plane `index`.
	/// Returns `None` for an absent, unmapped or read-only plane, or one larger than the
	/// `isize::MAX` bytes a slice can hold.
	///
	/// Planes can share memory, such as NV12's two planes in one `MemFd`, so only one is
	/// borrowed at a time.
	pub fn data_mut(&mut self, index: usize) -> Option<&mut [u8]> {
		let data = &self.datas().get(index)?.0;
		if data.data.is_null() || !DataFlags::from_bits_retain(data.flags).contains(DataFlags::WRITABLE) {
			return None;
		}
		let len = slice_len::<u8>(data.maxsize)?;
		// SAFETY: `from_raw` makes the plane's mapping exclusively writable while `self` is
		// borrowed, and `&mut self` keeps every other plane, which may overlap it, unborrowed.
		Some(unsafe { std::slice::from_raw_parts_mut(data.data.cast(), len) })
	}

	/// Mutably borrow the chunk of plane `index`, which says where its valid bytes lie, or
	/// `None` when the plane has no chunk.
	pub fn chunk_mut(&mut self, index: usize) -> Option<&mut Chunk> {
		let chunk = self.datas().get(index)?.0.chunk;
		// SAFETY: `from_raw` makes a non-null chunk exclusively borrowed while `self` is.
		unsafe { chunk.cast::<Chunk>().as_mut() }
	}

	/// The payload of the first metadata record of this kind.
	pub fn metadata(&self, kind: MetaType) -> Option<&[u8]> {
		if self.0.n_metas == 0 || self.0.metas.is_null() {
			return None;
		}
		let len = array_len::<crate::spa::sys::spa_meta>(self.0.n_metas);
		let records = unsafe { std::slice::from_raw_parts(self.0.metas, len) };
		let meta = records.iter().find(|m| m.type_ == kind.as_raw())?;
		if meta.size == 0 {
			return Some(&[]);
		}
		if meta.data.is_null() {
			return None;
		}
		let len = slice_len::<u8>(meta.size)?;
		Some(unsafe { std::slice::from_raw_parts(meta.data.cast(), len) })
	}

	/// The visible region of a video frame, or `None` when the producer set none.
	pub fn crop(&self) -> Option<Region> {
		// An unused region has a zero dimension, which `video_damage` ends at.
		let bytes = self.metadata(MetaType::VideoCrop)?;
		meta::video_damage(bytes).next().map(|crop| crop.region)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::spa::sys::spa_data;

	#[test]
	fn mapped_access_follows_plane_permissions() {
		let bytes: *mut u8 = Box::into_raw(Box::new([11u8, 22])).cast();
		let plane = Box::into_raw(Box::new(spa_data {
			type_: DataType::MemPtr.as_raw(),
			flags: DataFlags::READABLE.bits(),
			fd: -1,
			mapoffset: 0,
			maxsize: 2,
			data: bytes.cast(),
			chunk: std::ptr::null_mut(),
		}));
		// SAFETY: a zeroed buffer has no planes or metadata; it gets the one plane above.
		let raw = Box::into_raw(Box::new(unsafe { std::mem::zeroed::<crate::spa::sys::spa_buffer>() }));
		// SAFETY: every pointer is a live allocation above, borrowed one buffer at a time.
		unsafe {
			(*raw).n_datas = 1;
			(*raw).datas = plane;
			let set = |flags: DataFlags, data: *mut u8| {
				(*plane).flags = flags.bits();
				(*plane).data = data.cast();
			};
			let buffer = || Buffer::from_raw(raw);

			assert!(buffer().datas()[0].chunk().is_none());
			assert!(buffer().chunk_mut(0).is_none());
			assert_eq!(buffer().datas()[0].data(), Some([11, 22].as_slice()));
			assert!(buffer().data_mut(0).is_none());
			assert!(buffer().data_mut(1).is_none());
			set(DataFlags::WRITABLE, bytes);
			assert!(buffer().datas()[0].data().is_none());
			buffer().data_mut(0).unwrap()[1] = 33;
			set(DataFlags::READWRITE, bytes);
			assert_eq!(buffer().datas()[0].data(), Some([11, 33].as_slice()));
			set(DataFlags::READWRITE, std::ptr::null_mut());
			assert!(buffer().datas()[0].data().is_none());
			assert!(buffer().data_mut(0).is_none());

			drop(Box::from_raw(raw));
			drop(Box::from_raw(plane));
			drop(Box::from_raw(bytes.cast::<[u8; 2]>()));
		}
	}

	#[test]
	fn metadata_without_records() {
		// SAFETY: a zeroed buffer has no planes and a null metadata array.
		let mut raw = unsafe { std::mem::zeroed::<crate::spa::sys::spa_buffer>() };
		raw.n_metas = 3;
		// SAFETY: `raw` outlives the borrow, and its count points at no records.
		let buffer = unsafe { Buffer::from_raw(&mut raw) };
		assert_eq!(buffer.metadata(MetaType::Invalid), None);
	}
}
