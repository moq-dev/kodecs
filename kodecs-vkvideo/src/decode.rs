//! One synchronous Vulkan submission and NV12 readback per picture. The shared codec DPBs
//! own both the reference layer numbers and the downloaded frames still awaiting display.

use crate::device::{Inner, Instance, decode_operation};
use crate::resources::{Buffer, Command, Image, RANGE, image_barrier};
use crate::session::{NV12, VideoSession};
use crate::{Codec, Device, Error, check, unsupported, vk_error};
use ash::vk;
use bytes::Bytes;
use std::sync::Arc;

mod gpu;
mod h264;
mod h265;
use gpu::Session;
pub(crate) use gpu::probe;

/// A decoded picture in display order.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DecodedFrame {
	/// The caller's tag on the access unit, unaffected by reordering.
	pub timestamp: u64,
	/// Visible luma width in pixels.
	pub width: u32,
	/// Visible luma height in pixels.
	pub height: u32,
	/// Tightly packed NV12, visible Y rows followed by interleaved CbCr rows.
	pub data: Bytes,
}

#[derive(Clone)]
struct Slot {
	layer: u8,
	frame: DecodedFrame,
	// H.264 references carry both field counts, even for progressive pictures.
	fields: [i32; 2],
	// H.265 sub-layer non-reference pictures can still predict higher temporal layers.
	min_temporal_id: u8,
}

enum Stream {
	H264(h264::Stream),
	H265(h265::Stream),
}

/// A progressive 8-bit 4:2:0 hardware decoder. Supply one Annex B access unit per call.
/// The decoder waits for readback, then returns only pictures due in display order.
/// Call [`flush`](Self::flush) to retrieve the remaining pictures at end of stream.
pub struct Decoder {
	stream: Stream,
	device: Arc<Inner>,
	session: Session,
}

impl Decoder {
	/// Opens a stream on a device selected with [`Device::open_for`]. Resources are allocated
	/// when the first picture establishes the coded dimensions and reference requirements.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the device was not opened to decode this codec.
	pub fn new(device: &Device, codec: Codec) -> Result<Self, Error> {
		if !device.decodes(codec) {
			return Err(unsupported(format!(
				"{} was not opened to decode {codec:?}",
				device.name()
			)));
		}
		Ok(Self {
			device: device.0.clone(),
			stream: Stream::new(codec),
			session: Session::default(),
		})
	}

	/// Decodes one access unit. Parameter sets may precede the picture in a separate call.
	/// A picture can release several older pictures, or none.
	///
	/// # Errors
	///
	/// Invalid headers or references, unsupported streams and Vulkan failures are reported.
	/// After an error the stream is reset. Resume with parameter sets and a random access picture.
	/// Only the hardware processes entropy-coded data. Some drivers cannot report damage to it.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: u64) -> Result<Vec<DecodedFrame>, Error> {
		let result = match &mut self.stream {
			Stream::H264(stream) => stream.decode(&self.device, &mut self.session, access_unit, timestamp),
			Stream::H265(stream) => stream.decode(&self.device, &mut self.session, access_unit, timestamp),
		};
		if result.is_err() {
			self.session = Session::default();
			self.stream = Stream::new(match self.stream {
				Stream::H264(_) => Codec::H264,
				Stream::H265(_) => Codec::H265,
			});
		}
		result.map(|slots| slots.into_iter().map(|slot| slot.frame).collect())
	}

	/// Drains delayed pictures, keeping parameter sets for the next random access picture.
	pub fn flush(&mut self) -> Vec<DecodedFrame> {
		self.session = Session::default();
		let slots = match &mut self.stream {
			Stream::H264(stream) => stream.flush(),
			Stream::H265(stream) => stream.flush(),
		};
		slots.into_iter().map(|slot| slot.frame).collect()
	}
}

impl Stream {
	fn new(codec: Codec) -> Self {
		match codec {
			Codec::H264 => Self::H264(h264::Stream::new()),
			Codec::H265 => Self::H265(h265::Stream::new()),
		}
	}
}

fn invalid(error: impl std::fmt::Display) -> Error {
	Error::Bitstream(error.to_string())
}

fn annex_b(data: &[u8], budget: usize) -> Result<(), Error> {
	if data.len() > budget {
		return Err(invalid("access unit exceeds the codec's CPB"));
	}
	if !matches!(data.iter().position(|&b| b != 0), Some(i @ 2..) if data[i] == 1) {
		return Err(invalid("expected an Annex B start code"));
	}
	Ok(())
}

// Both codecs use Annex B. Frame explicitly because the parsers' streaming scanners
// skip malformed headers, which could leave a replaced parameter set active.
fn next_nal<'a>(data: &mut &'a [u8], budget: usize) -> Result<Option<(&'a [u8], usize)>, Error> {
	let before = data.len();
	let Some(raw) = kodecs_h264::split_annex_b(data, budget).map_err(invalid)? else {
		return Ok(None);
	};
	Ok(Some((raw, before - data.len() - 3)))
}

/// Just slice NALs, each starting at its three-byte Annex B prefix. Strictly increasing
/// addresses bound the offset array by the number of macroblocks or CTBs in the picture.
#[derive(Default)]
struct Slices {
	bytes: Vec<u8>,
	offsets: Vec<u32>,
	last: Option<u32>,
}

impl Slices {
	fn push(&mut self, address: u32, blocks: u32, raw: &[u8], budget: usize) -> Result<(), Error> {
		if address >= blocks || self.last.map_or(address != 0, |last| address <= last) {
			return Err(invalid("missing first slice, duplicate or unordered slice address"));
		}
		if self.bytes.len() + 3 + raw.len() > budget {
			return Err(invalid("slice data exceeds the stream's CPB"));
		}
		self.offsets.try_reserve(1)?;
		self.bytes.try_reserve(raw.len() + 3)?;
		self.offsets.push(self.bytes.len() as u32);
		self.bytes.extend_from_slice(&[0, 0, 1]);
		self.bytes.extend_from_slice(raw);
		self.last = Some(address);
		Ok(())
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
	codec: Codec,
	profile: u32,
	level: u32,
	coded: vk::Extent2D,
	// Visible rectangle in luma samples.
	x: u32,
	y: u32,
	width: u32,
	height: u32,
	references: u32,
}

impl Format {
	fn crop(mut self, [left, top, right, bottom]: [u32; 4]) -> Result<Self, Error> {
		self.x = left;
		self.y = top;
		let side = |size: u32, start, end| {
			size.checked_sub(start)
				.and_then(|n| n.checked_sub(end))
				.filter(|&n| n != 0 && n.is_multiple_of(2))
				.ok_or_else(|| invalid("empty or invalid crop"))
		};
		self.width = side(self.coded.width, left, right)?;
		self.height = side(self.coded.height, top, bottom)?;
		Ok(self)
	}

	/// After download, a layer is pinned only by a reference in the codec DPB. Display-only
	/// pictures already have independent CPU bytes. One extra layer holds the new picture.
	fn vacant(self, used: impl Iterator<Item = u8>) -> Result<u8, Error> {
		let mut free = (1u32 << (self.references + 1)) - 1;
		for layer in used {
			let bit = 1u32 << layer;
			if free & bit == 0 {
				return Err(invalid("duplicate or invalid reference layer"));
			}
			free &= !bit;
		}
		if free == 0 {
			return Err(invalid("too many active references"));
		}
		Ok(free.trailing_zeros() as u8)
	}
}
