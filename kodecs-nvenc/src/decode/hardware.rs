//! The NVDEC decoder object behind a stream.

use core::ffi::{c_int, c_short, c_uint, c_ulong};
use std::{mem, ptr, sync::Arc};

use super::{ulong, Codec, Error};
use crate::{
	cuda::{self, check, Buffers, Device, Size, Stream},
	cuvid,
	sys::{
		cuviddec::{
			cudaVideoChromaFormat, cudaVideoCreateFlags, cudaVideoDeinterlaceMode, cudaVideoSurfaceFormat,
			CUvideodecoder, CUVIDDECODECREATEINFO, CUVIDPICPARAMS, CUVIDPROCPARAMS, CUVIDRECONFIGUREDECODERINFO,
		},
		nvcuvid::CUVIDPARSERDISPINFO,
	},
};

/// What a hardware decoder is created for and cannot change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Mode {
	pub codec: Codec,
	pub deinterlace: cudaVideoDeinterlaceMode,
}

/// The pictures a hardware decoder is configured for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Geometry {
	/// The size the bitstream codes.
	pub coded: Size,
	/// The part to display.
	pub crop: Rect,
	/// The whole output surface that part is scaled to.
	target: Rect,
}

/// A rectangle as the driver takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rect {
	pub left: c_short,
	pub top: c_short,
	pub right: c_short,
	pub bottom: c_short,
}

impl Rect {
	/// The rectangle, or `None` when it does not lie within `bounds` or a side does not fit the
	/// driver's type.
	pub(super) fn within(bounds: Size, [left, top, right, bottom]: [c_int; 4]) -> Option<Self> {
		let ordered = left >= 0 && top >= 0 && left < right && top < bottom;
		if !ordered || right.unsigned_abs() > bounds.width || bottom.unsigned_abs() > bounds.height {
			return None;
		}
		Some(Self {
			left: left.try_into().ok()?,
			top: top.try_into().ok()?,
			right: right.try_into().ok()?,
			bottom: bottom.try_into().ok()?,
		})
	}

	/// All of a surface of `size`, or `None` when the driver's type cannot hold it.
	fn whole(size: Size) -> Option<Self> {
		let side = |side: u32| c_int::try_from(side).ok();
		Self::within(size, [0, 0, side(size.width)?, side(size.height)?])
	}

	fn size(self) -> Size {
		let side = |from: c_short, to: c_short| u32::from(to.abs_diff(from));
		Size::new(side(self.left, self.right), side(self.top, self.bottom))
	}
}

impl Geometry {
	/// Decode whole `coded` pictures, cropped to `crop` and scaled to `scale`, or left at the crop's
	/// size, less an odd last row or column, which NV12 cannot hold.
	pub(super) fn new(coded: Size, crop: [c_int; 4], scale: Option<Size>) -> Result<Self, Error> {
		let invalid = || Error::Unsupported(format!("a display area of {crop:?} in a {coded} picture"));
		let mut crop = Rect::within(coded, crop).ok_or_else(invalid)?;
		let target = match scale {
			Some(scale) => check_scale(scale)?,
			None => {
				let size = crop.size();
				crop.right -= (size.width % 2) as c_short;
				crop.bottom -= (size.height % 2) as c_short;
				check_scale(crop.size()).map_err(|_| invalid())?
			}
		};
		Ok(Self { coded, crop, target })
	}

	/// The size of the pictures that come out.
	pub(super) fn output(self) -> Size {
		self.target.size()
	}
}

/// The output surface for pictures scaled to `size`, refused when NV12 or the driver cannot hold it.
pub(super) fn check_scale(size: Size) -> Result<Rect, cuda::Error> {
	size.check_nv12()?;
	Rect::whole(size).ok_or_else(|| cuda::Error::Invalid(format!("NVDEC cannot scale to {size}")))
}

/// An NVDEC decoder object, destroyed on drop.
pub(super) struct Hardware {
	api: &'static cuvid::Api,
	device: Arc<dyn Device>,
	raw: CUvideodecoder,
	pub mode: Mode,
	/// The largest coded picture it can be reconfigured for.
	max: Size,
	/// The decode surfaces it was created with, which the parser cycles through.
	pub surfaces: c_int,
	/// A failed copy may leave a surface mapped, so the decoder must never be destroyed.
	pub retired: bool,
}

// SAFETY: a decoder object belongs to its CUDA context, not to a thread, and every call on it binds
// that context first. Only the parser is confined to a thread.
unsafe impl Send for Hardware {}

impl Drop for Hardware {
	fn drop(&mut self) {
		if self.device.bind().is_ok() {
			// SAFETY: the decoder is live, its context current, and each picture mapped was unmapped.
			unsafe { (self.api.destroy_decoder)(self.raw) };
		}
	}
}

impl Hardware {
	/// Create a decoder for `geometry`, with room to be reconfigured for pictures up to `max`.
	pub(super) fn new(
		api: &'static cuvid::Api,
		device: &Arc<dyn Device>,
		mode: Mode,
		geometry: Geometry,
		max: Size,
		surfaces: c_int,
	) -> Result<Self, cuda::Error> {
		let Geometry { coded, crop, target } = geometry;
		let output = geometry.output();
		let mut info = CUVIDDECODECREATEINFO {
			ulWidth: ulong(coded.width),
			ulHeight: ulong(coded.height),
			ulNumDecodeSurfaces: surfaces as c_ulong,
			CodecType: mode.codec.raw(),
			ChromaFormat: cudaVideoChromaFormat::cudaVideoChromaFormat_420,
			ulCreationFlags: ulong(cudaVideoCreateFlags::cudaVideoCreate_PreferCUVID.0),
			bitDepthMinus8: 0,
			ulMaxWidth: ulong(max.width),
			ulMaxHeight: ulong(max.height),
			OutputFormat: cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12,
			DeinterlaceMode: mode.deinterlace,
			ulTargetWidth: ulong(output.width),
			ulTargetHeight: ulong(output.height),
			// Each picture is unmapped before the next is mapped, so a second surface leaves the
			// hardware one to write meanwhile.
			ulNumOutputSurfaces: 2,
			..Default::default()
		};
		info.display_area.left = crop.left;
		info.display_area.top = crop.top;
		info.display_area.right = crop.right;
		info.display_area.bottom = crop.bottom;
		info.target_rect.right = target.right;
		info.target_rect.bottom = target.bottom;

		device.bind()?;
		let mut raw = ptr::null_mut();
		// SAFETY: `info` is initialized and the context is current.
		check("cuvidCreateDecoder", unsafe {
			(api.create_decoder)(&mut raw, &mut info)
		})?;
		Ok(Self {
			api,
			device: device.clone(),
			raw,
			mode,
			max,
			surfaces,
			retired: false,
		})
	}

	/// Whether [`Self::reconfigure`] can fit it to a stream.
	pub(super) fn fits(&self, device: &dyn Device, mode: Mode, coded: Size, surfaces: c_int) -> bool {
		self.device.context() == device.context()
			&& self.mode == mode
			&& self.surfaces >= surfaces
			&& holds(self.max, coded)
	}

	/// Decode pictures of another `geometry`, which [`Self::fits`] accepted, from here on.
	///
	/// # Safety
	///
	/// The context must be current, and the parser in its sequence callback.
	pub(super) unsafe fn reconfigure(&mut self, geometry: Geometry) -> Result<(), cuda::Error> {
		let Geometry { coded, crop, target } = geometry;
		let output = geometry.output();
		let mut info = CUVIDRECONFIGUREDECODERINFO {
			ulWidth: coded.width,
			ulHeight: coded.height,
			ulTargetWidth: output.width,
			ulTargetHeight: output.height,
			ulNumDecodeSurfaces: self.surfaces as c_uint,
			..Default::default()
		};
		info.display_area.left = crop.left;
		info.display_area.top = crop.top;
		info.display_area.right = crop.right;
		info.display_area.bottom = crop.bottom;
		info.target_rect.right = target.right;
		info.target_rect.bottom = target.bottom;
		// SAFETY: the decoder is live with nothing mapped, and the caller vouches for the rest.
		check("cuvidReconfigureDecoder", unsafe {
			(self.api.reconfigure_decoder)(self.raw, &mut info)
		})
	}

	/// Decode one picture into a surface.
	///
	/// # Safety
	///
	/// The context must be current, and `params` the parser's.
	pub(super) unsafe fn decode(&self, params: *mut CUVIDPICPARAMS) -> Result<(), cuda::Error> {
		// SAFETY: the decoder is live, and the caller vouches for the rest.
		check("cuvidDecodePicture", unsafe {
			(self.api.decode_picture)(self.raw, params)
		})
	}

	/// Copy a decoded picture out of its surface on `stream`, and wait for it.
	///
	/// # Safety
	///
	/// The context must be current and own `stream`, `info` must be the parser's, and `buffers` must
	/// have the configured target size.
	pub(super) unsafe fn copy_out(
		&mut self,
		info: &CUVIDPARSERDISPINFO,
		progressive: bool,
		buffers: &Buffers,
		stream: &Stream,
	) -> Result<cuda::Buffer, cuda::Error> {
		let mut params = CUVIDPROCPARAMS {
			progressive_frame: progressive.into(),
			second_field: 0,
			top_field_first: info.top_field_first,
			// nvcuvid.h: -1 marks a field whose pair never came.
			unpaired_field: (info.repeat_first_field < 0).into(),
			output_stream: stream.raw().cast(),
			..Default::default()
		};
		// Output surfaces are few, so copy each picture out rather than lend it to the caller.
		let mut buffer = buffers.alloc()?;
		let (mut address, mut pitch) = (0, 0);
		// SAFETY: the decoder is live, and the caller vouches for the picture, context, and stream.
		check("cuvidMapVideoFrame", unsafe {
			(self.api.map_video_frame)(self.raw, info.picture_index, &mut address, &mut pitch, &mut params)
		})?;
		let mapped = Mapped {
			hardware: self,
			address,
		};
		// SAFETY: the surface holds NV12 of the target size at this pitch. Keep both ends
		// alive if the stream cannot confirm completion, including the decoder that owns
		// the mapped surface. An enqueue failure still unmaps through the guard.
		unsafe {
			buffer.enqueue(address, pitch, stream.raw())?;
			if let Err(error) = buffer.synchronize(stream.raw()) {
				mem::forget(mapped);
				self.retired = true;
				return Err(error);
			}
		}
		Ok(buffer)
	}
}

/// A mapped output surface, unmapped on drop, even by a panic. One that fails to unmap is lost to the
/// decoder, whose next map then fails.
struct Mapped<'a> {
	hardware: &'a Hardware,
	address: u64,
}

impl Drop for Mapped<'_> {
	fn drop(&mut self) {
		// SAFETY: `copy_out` just mapped it with the context current, and is done with it.
		unsafe { (self.hardware.api.unmap_video_frame)(self.hardware.raw, self.address) };
	}
}

/// Whether a decoder created for pictures up to `max` has room for `coded` ones.
pub(super) fn holds(max: Size, coded: Size) -> bool {
	coded.width <= max.width && coded.height <= max.height
}
