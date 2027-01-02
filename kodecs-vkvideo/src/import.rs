//! RGB images another device exported, and the handoffs that pass them back and forth.

use crate::device::{Device, Inner};
use crate::resources::{Command, Image, ImportFd, image_barrier};
use crate::{Error, api, check, unsupported, vk_error};
use ash::vk;
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;

/// Pixel format of an external image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PixelFormat {
	/// `VK_FORMAT_R8G8B8A8_UNORM`, or `DRM_FORMAT_ABGR8888`.
	Rgba8,
	/// `VK_FORMAT_B8G8R8A8_UNORM`, or `DRM_FORMAT_ARGB8888`.
	Bgra8,
}

/// Where one memory plane of a DMA-BUF image lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DmaBufPlane {
	/// Byte offset into the DMA-BUF.
	pub offset: u64,
	/// Bytes from one row to the next.
	pub stride: u64,
}

/// The memory holding an external image.
#[derive(Debug)]
#[non_exhaustive]
pub enum ExternalMemory {
	/// A Vulkan allocation exported as `OPAQUE_FD`.
	OpaqueFd {
		/// The exported handle.
		fd: OwnedFd,
		/// The memory type index it was allocated with.
		memory_type: u32,
		/// The size it was allocated with.
		size: u64,
	},
	/// A DMA-BUF.
	DmaBuf {
		/// The buffer, which holds every plane.
		fd: OwnedFd,
		/// The DRM format modifier describing its tiling.
		modifier: u64,
		/// Its memory planes, in the modifier's order.
		planes: Vec<DmaBufPlane>,
	},
}

/// An external image to import with [`Device::import`].
#[derive(Debug)]
pub struct ExternalImageDesc {
	/// Width in pixels, which an encoder scales to its own.
	pub width: NonZeroU32,
	/// Height in pixels, which an encoder scales to its own.
	pub height: NonZeroU32,
	/// Pixel format.
	pub format: PixelFormat,
	/// Memory.
	pub memory: ExternalMemory,
	/// A timeline semaphore exported as `OPAQUE_FD`, to order the handoffs on the GPU. Without one,
	/// the producer finishes its writes before each [`ImportedImage::acquire`], and waits for
	/// [`ImportedImage::wait_release`] before the next ones.
	pub timeline: Option<OwnedFd>,
}

/// The timeline values of one handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Timeline {
	/// The producer signals this once the image is ready to read.
	pub ready: u64,
	/// This crate signals this, greater, value once it has read the image.
	pub complete: u64,
}

/// An external image an encoder can read. It belongs to its producer, except between
/// [`acquire`](Self::acquire) and [`release`](Self::release).
///
/// Dropping it waits for the reads submitted so far, so a producer must not leave a `ready` value
/// this waits on unsignalled.
pub struct ImportedImage {
	import: Arc<Import>,
	size: (u32, u32),
	handoff: api::HandoffState,
}

pub(crate) struct Import {
	device: Arc<Inner>,
	pub(crate) image: Image,
	semaphore: Option<vk::Semaphore>,
	/// Signalled by a release.
	fence: vk::Fence,
	acquire: Command,
	release: Command,
}

impl Device {
	/// Imports an external image, which encoders on this device can then read.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the driver cannot import such an image, or its memory is too small
	/// for it.
	///
	/// # Safety
	///
	/// - The handles are valid exports of the kinds `desc` gives them, of a 2D image with one mip
	///   level, layer, and sample, no create flags, and exclusive sharing.
	/// - An `OPAQUE_FD` comes from this device and driver, as their UUIDs tell, and is a dedicated
	///   allocation bound at offset 0 to an image of optimal tiling and `TRANSFER_DST | SAMPLED |
	///   STORAGE` usage.
	/// - A DMA-BUF's `planes` give the `offset` and `stride` its exporter laid each plane out with
	///   under `modifier`, and every byte those layouts span for the image's size and format lies
	///   within the DMA-BUF. The driver trusts them: it may neither check nor report a wrong one.
	/// - Between a [`release`](ImportedImage::release) and the next
	///   [`acquire`](ImportedImage::acquire) that waits for it, the producer leaves the image in
	///   `GENERAL` layout and releases its queue family ownership with both layouts `GENERAL`: to
	///   `VK_QUEUE_FAMILY_EXTERNAL` for an `OPAQUE_FD`, or `VK_QUEUE_FAMILY_FOREIGN_EXT` for a
	///   DMA-BUF. A producer other than Vulkan only finishes its writes.
	/// - The producer does not touch the image from then until the release completes.
	pub unsafe fn import(&self, desc: ExternalImageDesc) -> Result<ImportedImage, Error> {
		let size = (desc.width.get(), desc.height.get());
		let has_timeline = desc.timeline.is_some();
		let import = Import::new(&self.0, desc)?;
		Ok(ImportedImage {
			import: Arc::new(import),
			size,
			handoff: api::HandoffState::new(has_timeline),
		})
	}
}

impl Import {
	fn new(device: &Arc<Inner>, desc: ExternalImageDesc) -> Result<Self, Error> {
		let format = match desc.format {
			PixelFormat::Rgba8 => vk::Format::R8G8B8A8_UNORM,
			PixelFormat::Bgra8 => vk::Format::B8G8R8A8_UNORM,
		};
		let extent = vk::Extent2D {
			width: desc.width.get(),
			height: desc.height.get(),
		};
		let info = vk::ImageCreateInfo::default()
			.image_type(vk::ImageType::TYPE_2D)
			.format(format)
			.extent(extent.into())
			.mip_levels(1)
			.array_layers(1)
			.samples(vk::SampleCountFlags::TYPE_1)
			.sharing_mode(vk::SharingMode::EXCLUSIVE)
			.initial_layout(vk::ImageLayout::UNDEFINED);
		let memory_fd = device
			.external
			.memory
			.as_ref()
			.ok_or_else(|| unsupported("the device imports no file descriptors"))?;
		let (image, owner) = match desc.memory {
			ExternalMemory::OpaqueFd { fd, memory_type, size } => {
				let handle = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;
				let memory_types = 1u32
					.checked_shl(memory_type)
					.ok_or_else(|| unsupported("a Vulkan memory type index is below 32"))?;
				// An importer must create the image exactly as its exporter did.
				let info = info.tiling(vk::ImageTiling::OPTIMAL).usage(
					vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE,
				);
				importable(device, &info, handle, None)?;
				let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle);
				let import = ImportFd {
					fd,
					handle,
					memory_types,
					available: size,
				};
				(
					Image::import(device, &info.push_next(&mut external), import)?,
					vk::QUEUE_FAMILY_EXTERNAL,
				)
			}
			ExternalMemory::DmaBuf { fd, modifier, planes } => {
				if !device.external.dma_buf {
					return Err(unsupported("the device imports no DMA-BUF images"));
				}
				let handle = vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT;
				let expected = plane_count(device, format, modifier)?;
				if planes.len() != expected as usize {
					return Err(unsupported(format!(
						"modifier {modifier:#x} has {expected} memory planes rather than {}",
						planes.len()
					)));
				}
				let available = dma_buf_size(&fd)?;
				let info = info
					.tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
					.usage(vk::ImageUsageFlags::SAMPLED);
				importable(device, &info, handle, Some(modifier))?;
				let mut properties = vk::MemoryFdPropertiesKHR::default();
				// SAFETY: the caller promised a DMA-BUF.
				check("query DMA-BUF memory types", unsafe {
					memory_fd.get_memory_fd_properties(handle, fd.as_raw_fd(), &mut properties)
				})?;
				let layouts: Vec<_> = planes
					.iter()
					.map(|plane| vk::SubresourceLayout {
						offset: plane.offset,
						row_pitch: plane.stride,
						..Default::default()
					})
					.collect();
				let mut layout = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
					.drm_format_modifier(modifier)
					.plane_layouts(&layouts);
				let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(handle);
				let import = ImportFd {
					fd,
					handle,
					memory_types: properties.memory_type_bits,
					available,
				};
				let info = info.push_next(&mut external).push_next(&mut layout);
				(Image::import(device, &info, import)?, vk::QUEUE_FAMILY_FOREIGN_EXT)
			}
		};

		let family = device.compute.family;
		let mut import = Self {
			device: device.clone(),
			image,
			semaphore: None,
			fence: vk::Fence::null(),
			acquire: Command::new(device, family)?,
			release: Command::new(device, family)?,
		};
		// Ownership moves in both directions with the contents kept.
		let ownership = |from, to| {
			image_barrier(import.image.raw)
				.old_layout(vk::ImageLayout::GENERAL)
				.new_layout(vk::ImageLayout::GENERAL)
				.src_queue_family_index(from)
				.dst_queue_family_index(to)
		};
		let read = (
			vk::PipelineStageFlags2::COMPUTE_SHADER,
			vk::AccessFlags2::SHADER_SAMPLED_READ,
		);
		let acquire = ownership(owner, family)
			.src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
			.dst_stage_mask(read.0)
			.dst_access_mask(read.1);
		let release = ownership(family, owner).src_stage_mask(read.0).src_access_mask(read.1);
		let api = &device.raw;
		// SAFETY: both commands are new, and the barriers name this import's image.
		unsafe {
			let barrier = |command, barrier| {
				api.cmd_pipeline_barrier2(
					command,
					&vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
				);
			};
			import.acquire.record(|command| barrier(command, acquire))?;
			import.release.record(|command| barrier(command, release))?;
			import.fence = check(
				"create a release fence",
				api.create_fence(&vk::FenceCreateInfo::default(), None),
			)?;
		}
		if let Some(timeline) = desc.timeline {
			import.import_timeline(timeline)?;
		}
		Ok(import)
	}

	fn import_timeline(&mut self, fd: OwnedFd) -> Result<(), Error> {
		let external = self
			.device
			.external
			.semaphore
			.as_ref()
			.ok_or_else(|| unsupported("the device imports no semaphores"))?;
		let mut kind = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
		let info = vk::SemaphoreCreateInfo::default().push_next(&mut kind);
		// SAFETY: the device enabled timeline semaphores.
		let semaphore = check("create a semaphore", unsafe {
			self.device.raw.create_semaphore(&info, None)
		})?;
		self.semaphore = Some(semaphore);
		let info = vk::ImportSemaphoreFdInfoKHR::default()
			.semaphore(semaphore)
			.handle_type(vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD)
			.fd(fd.as_raw_fd());
		// SAFETY: the caller promised an exported timeline semaphore.
		check("import a timeline semaphore", unsafe {
			external.import_semaphore_fd(&info)
		})?;
		// A successful import gave Vulkan the descriptor.
		std::mem::forget(fd);
		Ok(())
	}
}

impl Drop for Import {
	fn drop(&mut self) {
		// The acquire and release run on this queue, as do the conversions between them.
		self.device.compute.wait_idle(&self.device);
		// SAFETY: the queue is idle, and only this import submits its commands.
		unsafe {
			self.device.raw.destroy_fence(self.fence, None);
			if let Some(semaphore) = self.semaphore {
				self.device.raw.destroy_semaphore(semaphore, None);
			}
		}
	}
}

/// Fails unless the driver imports an image like `info` from `handle`.
fn importable(
	device: &Inner,
	info: &vk::ImageCreateInfo<'_>,
	handle: vk::ExternalMemoryHandleTypeFlags,
	modifier: Option<u64>,
) -> Result<(), Error> {
	let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default().handle_type(handle);
	let mut tiling = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
		.drm_format_modifier(modifier.unwrap_or_default())
		.sharing_mode(info.sharing_mode);
	let mut query = vk::PhysicalDeviceImageFormatInfo2::default()
		.format(info.format)
		.ty(info.image_type)
		.tiling(info.tiling)
		.usage(info.usage)
		.push_next(&mut external);
	if modifier.is_some() {
		query = query.push_next(&mut tiling);
	}
	let mut memory = vk::ExternalImageFormatProperties::default();
	let mut properties = vk::ImageFormatProperties2::default().push_next(&mut memory);
	let refused = || {
		unsupported(format!(
			"the device cannot import a {:?} image from {handle:?}",
			info.format
		))
	};
	// SAFETY: the chained structures are core, or belong to an extension the caller checked.
	match unsafe {
		device
			.instance
			.raw
			.get_physical_device_image_format_properties2(device.physical, &query, &mut properties)
	} {
		Ok(()) => {}
		Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED) => return Err(refused()),
		Err(error) => return Err(vk_error("query external image support", error)),
	}
	let max = properties.image_format_properties.max_extent;
	let features = memory.external_memory_properties.external_memory_features;
	if !features.contains(vk::ExternalMemoryFeatureFlags::IMPORTABLE) {
		return Err(refused());
	}
	if info.extent.width > max.width || info.extent.height > max.height {
		return Err(unsupported(format!(
			"the device reads external images up to {}x{}",
			max.width, max.height
		)));
	}
	Ok(())
}

/// The memory planes a sampled image of `format` has under `modifier`.
fn plane_count(device: &Inner, format: vk::Format, modifier: u64) -> Result<u32, Error> {
	let api = &device.instance.raw;
	let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
	let mut properties = vk::FormatProperties2::default().push_next(&mut list);
	// SAFETY: the caller checked the extension. Without an array this writes only the count.
	unsafe { api.get_physical_device_format_properties2(device.physical, format, &mut properties) };
	let mut modifiers = vec![vk::DrmFormatModifierPropertiesEXT::default(); list.drm_format_modifier_count as usize];
	let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut modifiers);
	let mut properties = vk::FormatProperties2::default().push_next(&mut list);
	// SAFETY: as above, and the array has the count's entries.
	unsafe { api.get_physical_device_format_properties2(device.physical, format, &mut properties) };
	let filterable = vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
	modifiers
		.iter()
		.find(|it| it.drm_format_modifier == modifier && it.drm_format_modifier_tiling_features.contains(filterable))
		.map(|it| it.drm_format_modifier_plane_count)
		.ok_or_else(|| {
			unsupported(format!(
				"the device cannot sample {format:?} with modifier {modifier:#x}"
			))
		})
}

/// The bytes a DMA-BUF holds, which it reports as the position of its end.
///
/// The producer's descriptor shares the position this moves. The kernel lets a DMA-BUF's be only the
/// start or the end, and does not tell which (it refuses `SEEK_CUR`), so this leaves it at the start.
pub(crate) fn dma_buf_size(fd: &OwnedFd) -> Result<u64, Error> {
	use std::io::{Seek, SeekFrom};
	let size = fd.try_clone().and_then(|fd| {
		let mut file = std::fs::File::from(fd);
		let size = file.seek(SeekFrom::End(0))?;
		file.seek(SeekFrom::Start(0))?;
		Ok(size)
	});
	size.map_err(|e| unsupported(format!("the DMA-BUF's size is unknown: {e}")))
}

impl ImportedImage {
	/// Width in pixels.
	pub fn width(&self) -> u32 {
		self.size.0
	}

	/// Height in pixels.
	pub fn height(&self) -> u32 {
		self.size.1
	}

	/// Takes the image from its producer, so that any number of encoders on the device can read
	/// it. With a timeline the GPU first waits for `ready`. Without one, the producer must have
	/// finished. This blocks until an earlier [`release`](Self::release) completes.
	///
	/// # Errors
	///
	/// [`Error::InvalidFrame`] if the image is already acquired, if `ready` is given without a
	/// timeline or missing with one, or if it does not exceed every earlier value.
	pub fn acquire(&mut self, ready: Option<u64>) -> Result<(), Error> {
		let (needs_wait, wait_val) = self.handoff.plan_acquire(ready).map_err(handoff_error)?;
		if needs_wait {
			self.wait_release()?;
		}
		let wait = self.import.semaphore.zip(wait_val);
		let device = &self.import.device;
		// SAFETY: the release that followed this command's last use has completed, and the import
		// keeps both alive until the queue is idle.
		unsafe {
			device
				.compute
				.submit(device, self.import.acquire.raw, wait, None, vk::Fence::null())?;
		}
		self.handoff.commit_acquire(ready);
		Ok(())
	}

	/// Returns the image to its producer once every read submitted so far is done. With a timeline
	/// the GPU then signals `complete`.
	///
	/// # Errors
	///
	/// [`Error::InvalidFrame`] if the image is not acquired, or `complete` is not as
	/// [`acquire`](Self::acquire) describes.
	pub fn release(&mut self, complete: Option<u64>) -> Result<(), Error> {
		let signal_val = self.handoff.plan_release(complete).map_err(handoff_error)?;
		let signal = self.import.semaphore.zip(signal_val);
		let device = &self.import.device;
		// SAFETY: acquiring waited for the previous use of this command and fence.
		unsafe {
			check("reset a release fence", device.raw.reset_fences(&[self.import.fence]))?;
			device
				.compute
				.submit(device, self.import.release.raw, None, signal, self.import.fence)?;
		}
		self.handoff.commit_release(complete);
		Ok(())
	}

	/// Blocks until the last [`release`](Self::release) completes, after which the producer may
	/// write the image again. Producers with a timeline can wait on that instead.
	pub fn wait_release(&mut self) -> Result<(), Error> {
		if matches!(self.handoff.phase, api::HandoffPhase::Releasing) {
			// SAFETY: the fence is live and its release submitted.
			check("wait for a release", unsafe {
				self.import
					.device
					.raw
					.wait_for_fences(&[self.import.fence], true, u64::MAX)
			})?;
			self.handoff.commit_wait_release();
		}
		Ok(())
	}

	/// What an encoder on `device` reads.
	pub(crate) fn readable(&self, device: &Arc<Inner>) -> Result<&Arc<Import>, Error> {
		if !Arc::ptr_eq(&self.import.device, device) {
			return Err(Error::InvalidFrame(
				"the external image was imported on another device".into(),
			));
		}
		if !matches!(self.handoff.phase, api::HandoffPhase::Acquired) {
			return Err(Error::InvalidFrame("acquire the external image first".into()));
		}
		Ok(&self.import)
	}
}

fn handoff_error(error: api::HandoffError) -> Error {
	match error {
		api::HandoffError::AlreadyAcquired => Error::InvalidFrame("the external image is already acquired".into()),
		api::HandoffError::NotAcquired => Error::InvalidFrame("the external image is not acquired".into()),
		api::HandoffError::TimelineRequired => Error::InvalidFrame("the image's timeline needs a value".into()),
		api::HandoffError::TimelineUnexpected => {
			Error::InvalidFrame("the image was imported without a timeline".into())
		}
		api::HandoffError::TimelineNotMonotonic(last) => {
			Error::InvalidFrame(format!("timeline value does not exceed {last}"))
		}
		api::HandoffError::HandoffNotOrdered => Error::InvalidFrame("a handoff completes after it is ready".into()),
	}
}

impl std::fmt::Debug for ImportedImage {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		let state = match self.handoff.phase {
			api::HandoffPhase::Idle => "Idle",
			api::HandoffPhase::Acquired => "Acquired",
			api::HandoffPhase::Releasing => "Releasing",
		};
		f.debug_struct("ImportedImage")
			.field("size", &self.size)
			.field("state", &state)
			.field("last", &self.handoff.last)
			.finish_non_exhaustive()
	}
}
