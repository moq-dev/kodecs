//! One synchronous Vulkan submission and NV12 readback per picture. The proven Rattle core
//! owns syntax parsing, DPB slot management, layer allocation, and Standard Video header packing;
//! this shell owns the decoded frame buffers and Vulkan handles.

use crate::device::{Inner, Instance, decode_operation};
use crate::resources::{Buffer, Command, Image, RANGE, image_barrier};
use crate::session::{NV12, VideoSession};
use crate::{Codec, Device, Error, api, check, unsupported, vk_error};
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

/// Only pictures awaiting display need a CPU buffer. GPU references live
/// independently in the session, even for pictures that are never shown.
#[derive(Default)]
struct Readbacks([Option<DecodedFrame>; 17]);

impl Readbacks {
	fn output(&mut self, slots: &[u8], out: &mut Vec<DecodedFrame>) {
		for &slot in slots {
			out.push(self.0[usize::from(slot)].take().expect("DPB output has a frame"));
		}
	}

	fn drain(&mut self, slots: &[u8], restart: bool) -> Vec<DecodedFrame> {
		let mut out = Vec::with_capacity(slots.len());
		self.output(slots, &mut out);
		if restart {
			// no_output_of_prior_pics_flag can discard delayed pictures without
			// including their slots in the output list.
			*self = Self::default();
		}
		out
	}

	fn store(&mut self, slot: Option<u8>, frame: DecodedFrame) {
		if let Some(slot) = slot {
			self.0[usize::from(slot)] = Some(frame);
		}
	}
}

#[cfg(test)]
mod test;

#[expect(
	clippy::large_enum_variant,
	reason = "one per stream, kept inline so construction and reset need no infallible allocation"
)]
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
	/// A codec [allocation failure](Error::OutOfMemory) leaves the stream unchanged.
	/// After other errors resume with parameter sets and a random access picture.
	/// Only the hardware processes entropy-coded data. Some drivers cannot report damage to it.
	pub fn decode(&mut self, access_unit: &[u8], timestamp: u64) -> Result<Vec<DecodedFrame>, Error> {
		let result = match &mut self.stream {
			Stream::H264(stream) => stream.decode(&self.device, &mut self.session, access_unit, timestamp),
			Stream::H265(stream) => stream.decode(&self.device, &mut self.session, access_unit, timestamp),
		};
		if matches!(result, Err(ref error) if !matches!(error, Error::OutOfMemory)) {
			self.session = Session::default();
			self.stream = Stream::new(match self.stream {
				Stream::H264(_) => Codec::H264,
				Stream::H265(_) => Codec::H265,
			});
		}
		result
	}

	/// Drains delayed pictures, keeping parameter sets for the next random access picture.
	pub fn flush(&mut self) -> Vec<DecodedFrame> {
		self.session = Session::default();
		match &mut self.stream {
			Stream::H264(stream) => stream.flush(),
			Stream::H265(stream) => stream.flush(),
		}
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

fn decode_error(error: api::DecodeError) -> Error {
	match error {
		api::DecodeError::OutOfMemory => Error::OutOfMemory,
		api::DecodeError::Bitstream(reason) => Error::Bitstream(reason.into()),
		api::DecodeError::Unsupported(reason) => Error::Unsupported(reason.into()),
	}
}

fn codec_from_core(codec: api::Codec) -> Codec {
	match codec {
		api::Codec::H264 => Codec::H264,
		api::Codec::H265 => Codec::H265,
	}
}
