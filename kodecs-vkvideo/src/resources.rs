//! Owners of the Vulkan objects a job uses. Whoever holds one drains its work before dropping it.

use crate::{Error, api, check, device::Inner, unsupported};
use ash::vk;
use std::mem::MaybeUninit;
use std::sync::Arc;

pub(crate) const RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
	aspect_mask: vk::ImageAspectFlags::COLOR,
	base_mip_level: 0,
	level_count: 1,
	base_array_layer: 0,
	layer_count: 1,
};

/// A barrier over a whole image that keeps its queue family.
pub(crate) fn image_barrier(image: vk::Image) -> vk::ImageMemoryBarrier2<'static> {
	vk::ImageMemoryBarrier2::default()
		.image(image)
		.src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
		.dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
		.subresource_range(RANGE)
}

pub(crate) struct Command {
	device: Arc<Inner>,
	pool: vk::CommandPool,
	pub(crate) raw: vk::CommandBuffer,
}

impl Command {
	pub(crate) fn new(device: &Arc<Inner>, family: u32) -> Result<Self, Error> {
		// SAFETY: a queue of this family was created with the device.
		let pool = check("create a command pool", unsafe {
			device
				.raw
				.create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(family), None)
		})?;
		let mut command = Self {
			device: device.clone(),
			pool,
			raw: vk::CommandBuffer::null(),
		};
		let info = vk::CommandBufferAllocateInfo::default()
			.command_pool(pool)
			.level(vk::CommandBufferLevel::PRIMARY)
			.command_buffer_count(1);
		// SAFETY: the pool is new and belongs to this device.
		command.raw = check("allocate a command buffer", unsafe {
			device.raw.allocate_command_buffers(&info)
		})?[0];
		Ok(command)
	}

	/// Replaces what the command does.
	///
	/// # Safety
	///
	/// The command is not pending.
	pub(crate) unsafe fn record(&mut self, record: impl FnOnce(vk::CommandBuffer)) -> Result<(), Error> {
		let api = &self.device.raw;
		// SAFETY: the command isn't pending, and `&mut self` makes this its only recording.
		unsafe {
			check(
				"reset a command pool",
				api.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty()),
			)?;
			check(
				"begin a command buffer",
				api.begin_command_buffer(self.raw, &vk::CommandBufferBeginInfo::default()),
			)?;
			record(self.raw);
			check("end a command buffer", api.end_command_buffer(self.raw))
		}
	}
}

impl Drop for Command {
	fn drop(&mut self) {
		// SAFETY: the owner drained the work using the pool.
		unsafe { self.device.raw.destroy_command_pool(self.pool, None) };
	}
}

/// Memory another device exported, for [`Image::new`] to bind.
#[cfg(unix)]
pub(crate) struct ImportFd {
	pub(crate) fd: std::os::fd::OwnedFd,
	pub(crate) handle: vk::ExternalMemoryHandleTypeFlags,
	/// The memory types the handle may be imported as.
	pub(crate) memory_types: u32,
	/// The bytes of the exported allocation.
	pub(crate) available: u64,
}

pub(crate) struct Image {
	device: Arc<Inner>,
	pub(crate) raw: vk::Image,
	pub(crate) view: vk::ImageView,
	memory: vk::DeviceMemory,
}

impl Image {
	/// Creates a device-local image and a view of all of it.
	pub(crate) fn new(device: &Arc<Inner>, info: &vk::ImageCreateInfo<'_>) -> Result<Self, Error> {
		Self::with_memory(device, info, |requirements, dedicated| {
			let kind = device
				.memory_type(requirements.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
				.ok_or_else(|| unsupported("no device-local memory for an image"))?;
			let info = dedicated.allocation_size(requirements.size).memory_type_index(kind);
			// SAFETY: the type and size satisfy the image this allocation is dedicated to.
			check("allocate image memory", unsafe {
				device.raw.allocate_memory(&info, None)
			})
		})
	}

	/// Creates an image in `import`'s memory, and a view of all of it.
	#[cfg(unix)]
	pub(crate) fn import(device: &Arc<Inner>, info: &vk::ImageCreateInfo<'_>, import: ImportFd) -> Result<Self, Error> {
		use std::os::fd::AsRawFd;
		Self::with_memory(device, info, |requirements, dedicated| {
			if import.available < requirements.size {
				return Err(unsupported(format!(
					"the exported allocation has {} bytes and the image needs {}",
					import.available, requirements.size
				)));
			}
			let bits = requirements.memory_type_bits & import.memory_types;
			let kind = device
				.memory_type(bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
				.or_else(|| device.memory_type(bits, vk::MemoryPropertyFlags::empty()))
				.ok_or_else(|| unsupported("the exported memory has no type the image can use"))?;
			// An OPAQUE_FD import repeats the exported allocation's size; a DMA-BUF's is the image's.
			let size = if import.handle == vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD {
				import.available
			} else {
				requirements.size
			};
			let mut external = vk::ImportMemoryFdInfoKHR::default()
				.handle_type(import.handle)
				.fd(import.fd.as_raw_fd());
			let info = dedicated
				.allocation_size(size)
				.memory_type_index(kind)
				.push_next(&mut external);
			// SAFETY: the caller promised a handle of this type, whose size and memory type were
			// checked, for an image created as this one is.
			let memory = check("import image memory", unsafe {
				device.raw.allocate_memory(&info, None)
			})?;
			// A successful import gave Vulkan the descriptor.
			std::mem::forget(import.fd);
			Ok(memory)
		})
	}

	fn with_memory(
		device: &Arc<Inner>,
		info: &vk::ImageCreateInfo<'_>,
		allocate: impl FnOnce(vk::MemoryRequirements, vk::MemoryAllocateInfo<'_>) -> Result<vk::DeviceMemory, Error>,
	) -> Result<Self, Error> {
		let api = &device.raw;
		// SAFETY: the caller chose a format, usage, and extent this device supports.
		let raw = check("create an image", unsafe { api.create_image(info, None) })?;
		let mut image = Self {
			device: device.clone(),
			raw,
			view: vk::ImageView::null(),
			memory: vk::DeviceMemory::null(),
		};
		// SAFETY: the image is live, and `allocate` returns memory made for it.
		unsafe {
			let requirements = api.get_image_memory_requirements(raw);
			let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(raw);
			image.memory = allocate(
				requirements,
				vk::MemoryAllocateInfo::default().push_next(&mut dedicated),
			)?;
			check("bind image memory", api.bind_image_memory(raw, image.memory, 0))?;
			let view = vk::ImageViewCreateInfo::default()
				.image(raw)
				.view_type(if info.array_layers == 1 {
					vk::ImageViewType::TYPE_2D
				} else {
					vk::ImageViewType::TYPE_2D_ARRAY
				})
				.format(info.format)
				.subresource_range(vk::ImageSubresourceRange {
					layer_count: info.array_layers,
					..RANGE
				});
			image.view = check("create an image view", api.create_image_view(&view, None))?;
		}
		Ok(image)
	}
}

impl Drop for Image {
	fn drop(&mut self) {
		// SAFETY: the owner drained the work using the image, or its setup failed.
		unsafe {
			self.device.raw.destroy_image_view(self.view, None);
			self.device.raw.destroy_image(self.raw, None);
			self.device.raw.free_memory(self.memory, None);
		}
	}
}

pub(crate) struct Buffer {
	device: Arc<Inner>,
	pub(crate) raw: vk::Buffer,
	pub(crate) size: u64,
	memory: vk::DeviceMemory,
}

impl Buffer {
	/// Creates a buffer in memory with the first of `preferences` the device has for it.
	pub(crate) fn new(
		device: &Arc<Inner>,
		info: &vk::BufferCreateInfo<'_>,
		preferences: &[vk::MemoryPropertyFlags],
	) -> Result<Self, Error> {
		let api = &device.raw;
		// SAFETY: the caller chose a usage, and a profile if any, this device supports.
		let raw = check("create a buffer", unsafe { api.create_buffer(info, None) })?;
		let mut buffer = Self {
			device: device.clone(),
			raw,
			size: info.size,
			memory: vk::DeviceMemory::null(),
		};
		// SAFETY: the buffer is live, and the allocation has the type and size it needs.
		unsafe {
			let requirements = api.get_buffer_memory_requirements(raw);
			let kind = preferences
				.iter()
				.find_map(|&flags| device.memory_type(requirements.memory_type_bits, flags))
				.ok_or_else(|| unsupported(format!("no {preferences:?} memory for a buffer")))?;
			let info = vk::MemoryAllocateInfo::default()
				.allocation_size(requirements.size)
				.memory_type_index(kind);
			buffer.memory = check("allocate buffer memory", api.allocate_memory(&info, None))?;
			check("bind buffer memory", api.bind_buffer_memory(raw, buffer.memory, 0))?;
		}
		Ok(buffer)
	}

	/// Writes a host-visible, host-coherent buffer, whose bytes nothing may have initialized.
	///
	/// # Safety
	///
	/// The memory is host-visible and coherent, and no pending work uses the buffer.
	pub(crate) unsafe fn write<T>(&mut self, access: impl FnOnce(&mut [MaybeUninit<u8>]) -> T) -> Result<T, Error> {
		// SAFETY: the caller's, and the range is the whole buffer.
		let mapping = unsafe { self.map(0, self.size)? };
		// SAFETY: `&mut self` makes this the only mapping, of `len` bytes that need no initial value.
		// Nothing on the device touches them meanwhile.
		Ok(access(unsafe {
			std::slice::from_raw_parts_mut(mapping.data.cast(), mapping.len)
		}))
	}

	/// Reads `size` bytes at `offset` of a host-visible, host-coherent buffer.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if the range is empty or not within the buffer.
	///
	/// # Safety
	///
	/// The memory is host-visible and coherent, no pending work uses the buffer, and finished work
	/// wrote the whole range if it is within the buffer.
	pub(crate) unsafe fn read<T>(
		&mut self,
		offset: u64,
		size: u64,
		access: impl FnOnce(&[u8]) -> T,
	) -> Result<T, Error> {
		// SAFETY: the caller's.
		let mapping = unsafe { self.map(offset, size)? };
		// SAFETY: `&mut self` makes this the only mapping, of `len` bytes the caller says are written.
		// Nothing on the device touches them meanwhile.
		Ok(access(unsafe { std::slice::from_raw_parts(mapping.data, mapping.len) }))
	}

	/// Maps a range, which is not empty and within the buffer or refused.
	///
	/// # Safety
	///
	/// The memory is host-visible, and no other mapping of it is live.
	unsafe fn map(&self, offset: u64, size: u64) -> Result<Mapping<'_>, Error> {
		// A slice spans at most `isize::MAX` bytes, which a 32-bit host's buffers can exceed.
		let len = api::check_mapping(offset, size, self.size, isize::MAX as u64).map_err(|error| match error {
			api::MappingError::OutOfBounds => unsupported(format!(
				"{size} bytes at {offset} are not within a buffer of {}",
				self.size
			)),
			api::MappingError::ExceedsAddressSpace => {
				unsupported(format!("a mapping of {size} bytes exceeds the address space"))
			}
		})?;
		// SAFETY: the caller's, and the range is not empty and within the buffer's memory.
		let data = check("map a buffer", unsafe {
			self.device
				.raw
				.map_memory(self.memory, offset, size, vk::MemoryMapFlags::empty())
		})?;
		Ok(Mapping {
			buffer: self,
			data: data.cast(),
			len,
		})
	}
}

/// Mapped bytes of a buffer, unmapped also when the access panics.
struct Mapping<'a> {
	buffer: &'a Buffer,
	data: *mut u8,
	len: usize,
}

impl Drop for Mapping<'_> {
	fn drop(&mut self) {
		// SAFETY: only [`Buffer::map`] makes this, over a live mapping.
		unsafe { self.buffer.device.raw.unmap_memory(self.buffer.memory) };
	}
}

impl Drop for Buffer {
	fn drop(&mut self) {
		// SAFETY: the owner drained the work using the buffer, or its setup failed.
		unsafe {
			self.device.raw.destroy_buffer(self.raw, None);
			self.device.raw.free_memory(self.memory, None);
		}
	}
}
