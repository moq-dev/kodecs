//! Metadata attached to a streaming buffer.
use crate::spa::sys;
/// A bitmap's [`VideoFormat`](crate::spa::param::video::VideoFormat) ID, size, stride, and offset in bytes.
pub use sys::spa_meta_bitmap as MetaBitmap;
/// A cursor's ID, position, hotspot, and offset to its [`MetaBitmap`] in bytes.
pub use sys::spa_meta_cursor as MetaCursorHeader;
/// One region of a video frame.
pub use sys::spa_meta_region as MetaVideoCrop;

/// A kind of metadata a buffer carries.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct MetaType(pub u32);

#[expect(non_upper_case_globals, reason = "pipewire-rs API names")]
impl MetaType {
	/// No valid kind.
	pub const Invalid: Self = Self(crate::spa::sys::SPA_META_Invalid);
	/// Timestamps and a sequence number.
	pub const Header: Self = Self(crate::spa::sys::SPA_META_Header);
	/// The visible region, a [`MetaVideoCrop`].
	pub const VideoCrop: Self = Self(crate::spa::sys::SPA_META_VideoCrop);
	/// The changed regions, which [`video_damage`] reads.
	pub const VideoDamage: Self = Self(crate::spa::sys::SPA_META_VideoDamage);
	/// A bitmap.
	pub const Bitmap: Self = Self(crate::spa::sys::SPA_META_Bitmap);
	/// A cursor, which [`MetaCursor`] reads.
	pub const Cursor: Self = Self(crate::spa::sys::SPA_META_Cursor);
	/// Timed control events.
	pub const Control: Self = Self(crate::spa::sys::SPA_META_Control);
	/// How many users the buffer still has.
	pub const Busy: Self = Self(crate::spa::sys::SPA_META_Busy);
	/// A rotation or flip to apply.
	pub const VideoTransform: Self = Self(crate::spa::sys::SPA_META_VideoTransform);
	/// DRM timeline points for explicit synchronization.
	pub const SyncTimeline: Self = Self(crate::spa::sys::SPA_META_SyncTimeline);

	/// Obtain a [`MetaType`] from a raw `spa_meta_type` variant.
	pub fn from_raw(raw: u32) -> Self {
		Self(raw)
	}

	/// Get the raw `spa_meta_type` representing this `MetaType`.
	pub fn as_raw(&self) -> u32 {
		self.0
	}
}

/// A cursor record and its inline image, bounded by the enclosing metadata size.
pub struct MetaCursor<'a> {
	/// Copy of the cursor ID, position, hotspot and bitmap offset.
	pub header: MetaCursorHeader,
	bytes: &'a [u8],
}

impl<'a> MetaCursor<'a> {
	/// Read the cursor header and borrow the metadata, returning `None` for a short header.
	pub fn from_bytes(bytes: &'a [u8]) -> Option<Self> {
		bytes.get(..size_of::<MetaCursorHeader>())?;
		// The header contains only integer fields. SPA permits an unaligned byte slice here.
		let header = unsafe { bytes.as_ptr().cast::<MetaCursorHeader>().read_unaligned() };
		Some(Self { header, bytes })
	}
	/// Borrow the bitmap with its header, or return `None` for absent or out-of-bounds image data.
	/// The slice spans the absolute byte stride times the height, including row padding.
	pub fn bitmap(&self) -> Option<(MetaBitmap, &'a [u8])> {
		let offset = self.header.bitmap_offset as usize;
		if self.header.id == 0 || offset < size_of::<MetaCursorHeader>() {
			return None;
		}
		let bytes = self.bytes.get(offset..)?;
		bytes.get(..size_of::<MetaBitmap>())?;
		// Like the cursor header, this header contains only integers.
		let image = unsafe { bytes.as_ptr().cast::<MetaBitmap>().read_unaligned() };
		let start = image.offset as usize;
		if image.format == 0 || start < size_of::<MetaBitmap>() {
			return None;
		}
		let len = (image.stride.unsigned_abs() as usize).checked_mul(image.size.height as usize)?;
		Some((image, bytes.get(start..)?.get(..len)?))
	}
}

/// Read whole crop rectangles up to SPA's first empty damage region.
pub fn video_damage(bytes: &[u8]) -> impl Iterator<Item = MetaVideoCrop> {
	bytes
		.as_chunks::<{ size_of::<MetaVideoCrop>() }>()
		.0
		.iter()
		.map(|part| {
			// spa_meta_region is an integer-only C record.
			unsafe { part.as_ptr().cast::<MetaVideoCrop>().read_unaligned() }
		})
		.take_while(|r| r.region.size.width != 0 && r.region.size.height != 0)
}
