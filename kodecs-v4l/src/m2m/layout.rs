use std::io;

use super::{Format, Rect};

/// Where the samples of an 8-bit 4:2:0 picture sit in a raw buffer.
///
/// A driver picks its own format, stride, and height. Chroma in the same plane as
/// luma starts after all of [`Format::height`], commonly 1088 rows for a picture of
/// 1080. A nonzero [`Plane::size`](super::Plane::size) bounds the visible bytes.
/// Extra padding at the end of a plane, as on `venus`, does not move chroma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
	/// Luma
	pub y: Component,
	/// The U plane, or both chroma planes interleaved, U first
	pub u: Component,
	/// The V plane, or `None` when [`u`](Self::u) holds it
	pub v: Option<Component>,
}

/// Where one component of a picture starts and how its rows follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Component {
	/// The plane that holds it
	pub plane: usize,
	/// Bytes into that plane's payload, as [`Frame::plane`](super::Frame::plane)
	/// and [`OutputBuffer::plane_mut`](super::OutputBuffer::plane_mut) return it
	pub offset: usize,
	/// Bytes from the start of one row to the next
	pub stride: usize,
}

impl Layout {
	/// Finds the `visible` part of a picture in `format`, one of `NV12`, `NM12`,
	/// `YU12`, and `YM12`.
	///
	/// Another format fails with [`io::ErrorKind::Unsupported`], and a `visible`
	/// that extends past the picture or starts between chroma samples (odd
	/// `left` or `top`) with [`io::ErrorKind::InvalidInput`].
	/// [`io::ErrorKind::InvalidData`] indicates an invalid plane count, an odd
	/// interleaved UV stride, an unrepresentable layout, or a reported plane
	/// size too small for the visible samples. The final row needs no trailing
	/// padding. A size of zero means the driver did not report a size.
	pub fn new(format: &Format, visible: Rect) -> io::Result<Self> {
		let planes = [0, 1, 2].map(|index| format.planes.get(index));
		let (y, u, v, has_v) = crate::rattle::layout(
			u32::from_le_bytes(format.fourcc.repr),
			format.width,
			format.height,
			format.planes.len().try_into().map_err(|_| io::ErrorKind::InvalidData)?,
			planes.map(|plane| plane.map_or(0, |p| p.stride)),
			planes.map(|plane| plane.map_or(0, |p| p.size)),
			[visible.left, visible.top, visible.width, visible.height],
		)?;
		let component = |values: [usize; 3]| Component {
			plane: values[0],
			offset: values[1],
			stride: values[2],
		};
		Ok(Self {
			y: component(y),
			u: component(u),
			v: has_v.then(|| component(v)),
		})
	}
}

#[cfg(test)]
mod test;
