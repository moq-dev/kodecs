use std::io;

use super::{Format, Rect};

/// Where the samples of an 8-bit 4:2:0 picture sit in a raw buffer.
///
/// A driver picks its own format, stride, and height. Chroma in the same plane as
/// luma starts after all of [`Format::height`], commonly 1088 rows for a picture of
/// 1080. Nothing is read into [`Plane::size`](super::Plane::size), as `venus` and
/// others make a plane larger than its rows need.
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
	/// An odd stride shared by luma and interleaved UV fails with
	/// [`io::ErrorKind::InvalidData`] because each UV pair takes two bytes.
	pub fn new(format: &Format, visible: Rect) -> io::Result<Self> {
		let fits = |start: u32, len: u32, limit| start.checked_add(len).is_some_and(|end| end <= limit);
		if !fits(visible.left, visible.width, format.width) || !fits(visible.top, visible.height, format.height) {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				format!("{visible:?} is not inside a {}x{} picture", format.width, format.height),
			));
		}

		let (interleaved, separate) = match &format.fourcc.repr {
			b"NV12" | b"NM12" => (true, 2),
			b"YU12" | b"YM12" => (false, 3),
			_ => {
				return Err(io::Error::new(
					io::ErrorKind::Unsupported,
					format!("{} is not a known 4:2:0 format", format.fourcc),
				))
			}
		};
		if !visible.left.is_multiple_of(2) || !visible.top.is_multiple_of(2) {
			return Err(io::Error::new(
				io::ErrorKind::InvalidInput,
				format!("4:2:0 crop origins must be even: {visible:?}"),
			));
		}
		// Keyed on the planes rather than the fourcc, as a driver may answer a
		// contiguous request with the format that splits them, or the reverse.
		let contiguous = match format.planes.len() {
			1 => true,
			planes if planes == separate => false,
			planes => {
				return Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver put {} in {planes} planes", format.fourcc),
				))
			}
		};

		// In 128 bits, which nothing made of a driver's 32-bit numbers here overflows.
		let [left, top, width, height] = [visible.left, visible.top, format.width, format.height].map(u128::from);
		// A driver that pads no row may leave the stride at zero.
		let stride = |plane: usize, width: u128| u128::from(format.planes[plane].stride).max(width);
		let at = |plane: usize, start: u128, left: u128, top: u128, stride: u128| {
			let offset = usize::try_from(start + top * stride + left);
			let stride = usize::try_from(stride);
			match (offset, stride) {
				(Ok(offset), Ok(stride)) => Ok(Component { plane, offset, stride }),
				_ => Err(io::Error::new(
					io::ErrorKind::InvalidData,
					format!("the driver's format is past the address space: {format:?}"),
				)),
			}
		};

		let luma = stride(0, width);
		let y = at(0, 0, left, top, luma)?;
		// Contiguous planes "follow each other immediately in memory", says the UAPI.
		let chroma_start = luma * height;

		// Chroma has half the samples in each direction, and two bytes a sample
		// when interleaved, so a pixel column is then a byte column.
		let (u, v) = match (interleaved, contiguous) {
			(true, true) => {
				if !luma.is_multiple_of(2) {
					return Err(io::Error::new(
						io::ErrorKind::InvalidData,
						format!("the contiguous {} stride must be even: {luma}", format.fourcc),
					));
				}
				(at(0, chroma_start, left, top / 2, luma)?, None)
			}
			(true, false) => (at(1, 0, left, top / 2, stride(1, width.div_ceil(2) * 2))?, None),
			(false, true) => {
				let chroma = luma.div_ceil(2);
				let v_start = chroma_start + chroma * height.div_ceil(2);
				(
					at(0, chroma_start, left / 2, top / 2, chroma)?,
					Some(at(0, v_start, left / 2, top / 2, chroma)?),
				)
			}
			(false, false) => (
				at(1, 0, left / 2, top / 2, stride(1, width.div_ceil(2)))?,
				Some(at(2, 0, left / 2, top / 2, stride(2, width.div_ceil(2)))?),
			),
		};
		Ok(Self { y, u, v })
	}
}

#[cfg(test)]
mod test;
