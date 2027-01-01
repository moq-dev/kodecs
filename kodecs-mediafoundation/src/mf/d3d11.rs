//! NV12 textures and the device Media Foundation shares.
use super::{Lock, win};
use crate::{
	Error, Nv12Frame, nv12_extent, nv12_len,
	policy::{Crop, nv12_rows},
};
use std::{ffi::c_void, num::NonZeroU32, ptr};
use windows::{
	Win32::{
		Foundation::HMODULE,
		Graphics::{
			Direct3D::D3D_DRIVER_TYPE_HARDWARE,
			Direct3D10::ID3D10Multithread,
			Direct3D11::{
				D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VIDEO_ENCODER, D3D11_BOX,
				D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
				D3D11_FORMAT_SUPPORT_RENDER_TARGET, D3D11_FORMAT_SUPPORT_SHADER_SAMPLE,
				D3D11_FORMAT_SUPPORT_VIDEO_ENCODER, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
				D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
				D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
			},
			Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
		},
		Media::MediaFoundation::{IMF2DBuffer, IMFDXGIBuffer, IMFSample},
	},
	core::Interface,
};

/// The default adapter's hardware device.
pub(super) fn device() -> Result<ID3D11Device, Error> {
	let mut device = None;
	// SAFETY: the out pointer lives through the call.
	unsafe {
		D3D11CreateDevice(
			None,
			D3D_DRIVER_TYPE_HARDWARE,
			HMODULE::default(),
			D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
			None,
			D3D11_SDK_VERSION,
			Some(&mut device),
			None,
			None,
		)
	}
	.map_err(win("D3D11CreateDevice"))?;
	device.ok_or(Error::Driver("null Direct3D 11 device"))
}

/// Let Media Foundation's threads use the device's immediate context beside ours.
pub(super) fn protect(device: &ID3D11Device) -> Result<(), Error> {
	let multithread = device
		.cast::<ID3D10Multithread>()
		.map_err(win("query ID3D10Multithread"))?;
	// SAFETY: the device is live. The call returns the previous setting.
	let _ = unsafe { multithread.SetMultithreadProtected(true) };
	Ok(())
}

/// A staging texture mapped for reading, unmapped on drop.
pub(super) struct Mapped<'a> {
	context: &'a ID3D11DeviceContext,
	texture: &'a ID3D11Texture2D,
	memory: D3D11_MAPPED_SUBRESOURCE,
}

impl<'a> Mapped<'a> {
	pub(super) fn new(context: &'a ID3D11DeviceContext, texture: &'a ID3D11Texture2D) -> Result<Self, Error> {
		let mut memory = D3D11_MAPPED_SUBRESOURCE::default();
		// SAFETY: the texture and out pointer are live, and drop balances the map.
		unsafe { context.Map(texture, 0, D3D11_MAP_READ, 0, Some(&mut memory)) }.map_err(win("map texture"))?;
		Ok(Self {
			context,
			texture,
			memory,
		})
	}
}

impl Drop for Mapped<'_> {
	fn drop(&mut self) {
		// SAFETY: balances the map taken in `new`.
		unsafe { self.context.Unmap(self.texture, 0) };
	}
}

/// An NV12 Direct3D 11 texture holding exactly one picture.
#[derive(Clone, Debug)]
pub struct Texture {
	raw: ID3D11Texture2D,
	device: ID3D11Device,
	width: NonZeroU32,
	height: NonZeroU32,
}

impl Texture {
	/// Wrap a single NV12 texture whose size is the picture's. Turns on its
	/// device's multithread protection, because textures may move between threads.
	pub fn new(raw: ID3D11Texture2D) -> Result<Self, Error> {
		let desc = describe(&raw);
		if desc.Format != DXGI_FORMAT_NV12 || desc.ArraySize != 1 || desc.MipLevels != 1 || desc.SampleDesc.Count != 1 {
			return Err(Error::Invalid(
				"expected one NV12 texture without mips or multisampling",
			));
		}
		nv12_len(desc.Width, desc.Height)?;
		// SAFETY: the texture is live.
		let device = unsafe { raw.GetDevice() }.map_err(win("GetDevice"))?;
		protect(&device)?;
		const EMPTY: Error = Error::Invalid("empty texture");
		Ok(Self {
			device,
			raw,
			width: NonZeroU32::new(desc.Width).ok_or(EMPTY)?,
			height: NonZeroU32::new(desc.Height).ok_or(EMPTY)?,
		})
	}

	/// The wrapped texture.
	pub fn as_d3d11(&self) -> &ID3D11Texture2D {
		&self.raw
	}

	/// The device that owns the texture.
	pub fn device(&self) -> &ID3D11Device {
		&self.device
	}

	/// Width in pixels.
	pub fn width(&self) -> NonZeroU32 {
		self.width
	}

	/// Height in pixels.
	pub fn height(&self) -> NonZeroU32 {
		self.height
	}

	/// Copy the picture to memory as packed NV12.
	pub fn to_nv12(&self) -> Result<Vec<u8>, Error> {
		let mut packed = Vec::with_capacity(nv12_len(self.width.get(), self.height.get())?);
		let staging = staging(&self.device, self.width, self.height)?;
		// SAFETY: both textures are live on this device with the same format and size.
		let context = unsafe {
			let context = self.device.GetImmediateContext().map_err(win("GetImmediateContext"))?;
			context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &self.raw, 0, None);
			context
		};
		let mapped = Mapped::new(&context, &staging)?;
		let stride = mapped.memory.RowPitch as usize;
		let len = nv12_extent(self.width.get(), self.height.get(), stride)
			.ok()
			.filter(|_| !mapped.memory.pData.is_null())
			.ok_or(Error::Driver("Direct3D 11 mapped an invalid texture"))?;
		// SAFETY: a mapped NV12 texture holds `height` Y rows then `height / 2` UV
		// rows, `stride` bytes apart, which `len` covers without passing `isize::MAX`.
		// It stays mapped and unwritten until `mapped` drops, after the slice is gone.
		let data = unsafe { std::slice::from_raw_parts(mapped.memory.pData.cast::<u8>(), len) };
		let frame = Nv12Frame {
			width: self.width,
			height: self.height,
			stride,
			data,
		};
		for row in nv12_rows(frame) {
			packed.extend_from_slice(row);
		}
		Ok(packed)
	}

	/// Copy the visible picture out of a decoder's sample. That stays on the GPU
	/// unless the decoder fell back to software for a stream the GPU cannot decode.
	///
	/// The decoder's textures come from a short pool. Holding one stalls the
	/// decoder, releasing its sample lets the next picture overwrite it, and they
	/// carry no binding a shader or encoder could use.
	///
	/// `stride` is the negotiated `MF_MT_DEFAULT_STRIDE`, if any.
	pub(super) fn copy_from(
		device: &ID3D11Device,
		sample: &IMFSample,
		crop: Crop,
		stride: Option<u32>,
	) -> Result<Self, Error> {
		let desc = nv12_desc(crop.width, crop.height);
		let desc = D3D11_TEXTURE2D_DESC {
			BindFlags: bind_flags(device)?,
			..desc
		};
		let owned = |raw| Self {
			raw,
			device: device.clone(),
			width: crop.width,
			height: crop.height,
		};
		// SAFETY: the sample is live.
		let (count, buffer) = unsafe {
			(
				sample.GetBufferCount().map_err(win("GetBufferCount"))?,
				sample.GetBufferByIndex(0).map_err(win("GetBufferByIndex"))?,
			)
		};
		// A decoder texture is a whole picture, so one among several buffers is not.
		let buffer = match buffer.cast::<IMFDXGIBuffer>() {
			Ok(buffer) if count == 1 => buffer,
			_ => {
				let picture = system_picture(sample, crop, stride)?;
				return Ok(owned(create(device, &desc, Some(&picture))?));
			}
		};
		// SAFETY: the buffer is live, and `GetResource` returns an owned reference
		// to the interface its IID names.
		let (source, index) = unsafe {
			let mut raw: *mut c_void = ptr::null_mut();
			buffer
				.GetResource(&ID3D11Texture2D::IID, &mut raw)
				.map_err(win("IMFDXGIBuffer::GetResource"))?;
			if raw.is_null() {
				return Err(Error::Driver("null decoder texture"));
			}
			let index = buffer.GetSubresourceIndex();
			(
				ID3D11Texture2D::from_raw(raw),
				index.map_err(win("GetSubresourceIndex"))?,
			)
		};
		let (right, bottom) = (crop.x + crop.width.get(), crop.y + crop.height.get());
		check_source(&describe(&source), index, right, bottom)?;
		let raw = create(device, &desc, None)?;
		let region = D3D11_BOX {
			left: crop.x,
			top: crop.y,
			front: 0,
			right,
			bottom,
			back: 1,
		};
		// SAFETY: both textures are NV12 on this device, and the even region is
		// inside the source and the same size as the destination.
		unsafe {
			let context = device.GetImmediateContext().map_err(win("GetImmediateContext"))?;
			context.CopySubresourceRegion(&raw, 0, 0, 0, 0, &source, index, Some(&region));
		}
		Ok(owned(raw))
	}
}

/// Refuse a decoder texture unless slice `index` holds NV12 out to `right` and
/// `bottom`. Copying from outside a texture reports nothing.
pub(super) fn check_source(desc: &D3D11_TEXTURE2D_DESC, index: u32, right: u32, bottom: u32) -> Result<(), Error> {
	// Without mips, a subresource index is an array slice.
	if desc.Format != DXGI_FORMAT_NV12
		|| desc.MipLevels != 1
		|| desc.SampleDesc.Count != 1
		|| index >= desc.ArraySize
		|| right > desc.Width
		|| bottom > desc.Height
	{
		return Err(Error::Driver("decoder texture does not hold its picture"));
	}
	Ok(())
}

/// Copy the visible picture out of a sample in system memory, in however many buffers.
pub(super) fn system_picture(sample: &IMFSample, crop: Crop, stride: Option<u32>) -> Result<Vec<u8>, Error> {
	// SAFETY: the sample is live.
	let (first, whole) = unsafe {
		(
			sample.GetBufferByIndex(0).map_err(win("GetBufferByIndex"))?,
			sample
				.ConvertToContiguousBuffer()
				.map_err(win("ConvertToContiguousBuffer"))?,
		)
	};
	// Locking or joining 2D buffers this way yields their rows without padding.
	// Others are laid out as the media type says.
	let stride = match first.cast::<IMF2DBuffer>() {
		Ok(_) => crop.stride(None)?,
		Err(_) => crop.stride(stride)?,
	};
	crop.pack(Lock::new(&whole)?.read(), stride)
}

/// Everything a consumer might bind an NV12 texture as that the driver supports.
fn bind_flags(device: &ID3D11Device) -> Result<u32, Error> {
	// SAFETY: the device is live.
	let support = unsafe { device.CheckFormatSupport(DXGI_FORMAT_NV12) }.map_err(win("CheckFormatSupport"))?;
	Ok([
		(D3D11_FORMAT_SUPPORT_SHADER_SAMPLE, D3D11_BIND_SHADER_RESOURCE),
		(D3D11_FORMAT_SUPPORT_RENDER_TARGET, D3D11_BIND_RENDER_TARGET),
		(D3D11_FORMAT_SUPPORT_VIDEO_ENCODER, D3D11_BIND_VIDEO_ENCODER),
	]
	.into_iter()
	.filter(|(supported, _)| support & supported.0 as u32 != 0)
	.fold(0, |flags, (_, bind)| flags | bind.0 as u32))
}

fn describe(texture: &ID3D11Texture2D) -> D3D11_TEXTURE2D_DESC {
	let mut desc = D3D11_TEXTURE2D_DESC::default();
	// SAFETY: the texture and out pointer are live.
	unsafe { texture.GetDesc(&mut desc) };
	desc
}

fn nv12_desc(width: NonZeroU32, height: NonZeroU32) -> D3D11_TEXTURE2D_DESC {
	D3D11_TEXTURE2D_DESC {
		Width: width.get(),
		Height: height.get(),
		MipLevels: 1,
		ArraySize: 1,
		Format: DXGI_FORMAT_NV12,
		SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
		Usage: D3D11_USAGE_DEFAULT,
		..Default::default()
	}
}

/// An NV12 texture the CPU can read.
pub(super) fn staging(device: &ID3D11Device, width: NonZeroU32, height: NonZeroU32) -> Result<ID3D11Texture2D, Error> {
	let desc = D3D11_TEXTURE2D_DESC {
		Usage: D3D11_USAGE_STAGING,
		CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
		..nv12_desc(width, height)
	};
	create(device, &desc, None)
}

/// Create an NV12 texture, holding `picture` if given: packed and the same size.
fn create(
	device: &ID3D11Device,
	desc: &D3D11_TEXTURE2D_DESC,
	picture: Option<&[u8]>,
) -> Result<ID3D11Texture2D, Error> {
	if picture.is_some_and(|picture| Ok(picture.len()) != nv12_len(desc.Width, desc.Height)) {
		return Err(Error::Driver("decoded picture has an unexpected size"));
	}
	let data = picture.map(|picture| D3D11_SUBRESOURCE_DATA {
		pSysMem: picture.as_ptr().cast(),
		SysMemPitch: desc.Width,
		SysMemSlicePitch: 0,
	});
	let mut texture = None;
	// SAFETY: every pointer lives through the call, and the initial data holds the
	// `height * 3 / 2` rows of `Width` bytes that an NV12 texture reads.
	unsafe { device.CreateTexture2D(desc, data.as_ref().map(|data| &raw const *data), Some(&mut texture)) }
		.map_err(win("CreateTexture2D"))?;
	texture.ok_or(Error::Driver("null Direct3D 11 texture"))
}
