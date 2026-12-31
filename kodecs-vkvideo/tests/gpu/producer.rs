//! A Vulkan producer of one exported BGRA image, with a device of its own.

use ash::vk;
use kodecs_vkvideo::{Device, DmaBufPlane, ExternalImageDesc, ExternalMemory, PixelFormat};
use std::num::NonZeroU32;
use std::os::fd::{FromRawFd, OwnedFd};

/// How a producer shares its image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Share {
	Opaque,
	/// A DMA-BUF tiled as a DRM format modifier says.
	DmaBuf(u64),
}

impl Share {
	fn handle(self) -> vk::ExternalMemoryHandleTypeFlags {
		match self {
			Self::Opaque => vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD,
			Self::DmaBuf(_) => vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
		}
	}
}

pub struct Producer {
	share: Share,
	/// The image's memory planes, for a DMA-BUF.
	planes: Vec<DmaBufPlane>,
	_entry: ash::Entry,
	instance: ash::Instance,
	device: ash::Device,
	queue: vk::Queue,
	family: u32,
	pool: vk::CommandPool,
	command: vk::CommandBuffer,
	fence: vk::Fence,
	image: vk::Image,
	memory: vk::DeviceMemory,
	memory_type: u32,
	size: u64,
	extent: (NonZeroU32, NonZeroU32),
	semaphore: vk::Semaphore,
	staging: vk::Buffer,
	staging_memory: vk::DeviceMemory,
	/// The value of the last upload.
	last: Option<u64>,
}

const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
const OPAQUE_SEMAPHORE: vk::ExternalSemaphoreHandleTypeFlags = vk::ExternalSemaphoreHandleTypeFlags::OPAQUE_FD;
const RANGE: vk::ImageSubresourceRange = vk::ImageSubresourceRange {
	aspect_mask: vk::ImageAspectFlags::COLOR,
	base_mip_level: 0,
	level_count: 1,
	base_array_layer: 0,
	layer_count: 1,
};

/// The physical device `consumer` is on.
///
/// # Safety
///
/// `instance` outlives the result.
unsafe fn physical(instance: &ash::Instance, consumer: &Device) -> vk::PhysicalDevice {
	// SAFETY: the instance is live, and the caller keeps it so.
	unsafe { instance.enumerate_physical_devices() }
		.unwrap()
		.into_iter()
		.find(|&physical| {
			let mut id = vk::PhysicalDeviceIDProperties::default();
			let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
			// SAFETY: the chained structure is core since Vulkan 1.1.
			unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
			id.device_uuid == consumer.device_uuid() && id.driver_uuid == consumer.driver_uuid()
		})
		.expect("the consumer's device")
}

/// Every modifier, and its count of memory planes, that `consumer`'s device exports such a BGRA
/// image with, for a shader to read.
pub fn modifiers(consumer: &Device, width: NonZeroU32, height: NonZeroU32) -> Vec<(u64, u32)> {
	// SAFETY: the queries chain only structures of extensions `Device` found on this device.
	unsafe {
		let entry = ash::Entry::load().unwrap();
		let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
		let instance = entry
			.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)
			.unwrap();
		let physical = physical(&instance, consumer);
		let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
		let mut properties = vk::FormatProperties2::default().push_next(&mut list);
		instance.get_physical_device_format_properties2(physical, FORMAT, &mut properties);
		let count = list.drm_format_modifier_count as usize;
		let mut modifiers = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
		let mut list = vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut modifiers);
		let mut properties = vk::FormatProperties2::default().push_next(&mut list);
		instance.get_physical_device_format_properties2(physical, FORMAT, &mut properties);
		let supported = modifiers
			.iter()
			.filter(|it| {
				let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
					.handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
				let mut tiling = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
					.drm_format_modifier(it.drm_format_modifier)
					.sharing_mode(vk::SharingMode::EXCLUSIVE);
				let info = vk::PhysicalDeviceImageFormatInfo2::default()
					.format(FORMAT)
					.ty(vk::ImageType::TYPE_2D)
					.tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
					.usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED)
					.push_next(&mut external)
					.push_next(&mut tiling);
				let mut memory = vk::ExternalImageFormatProperties::default();
				let mut properties = vk::ImageFormatProperties2::default().push_next(&mut memory);
				let found = instance.get_physical_device_image_format_properties2(physical, &info, &mut properties);
				let largest = properties.image_format_properties.max_extent;
				let both = vk::ExternalMemoryFeatureFlags::EXPORTABLE | vk::ExternalMemoryFeatureFlags::IMPORTABLE;
				found.is_ok()
					&& largest.width >= width.get()
					&& largest.height >= height.get()
					&& memory
						.external_memory_properties
						.external_memory_features
						.contains(both)
			})
			.map(|it| (it.drm_format_modifier, it.drm_format_modifier_plane_count))
			.collect();
		instance.destroy_instance(None);
		supported
	}
}

impl Producer {
	/// Opens the physical device `consumer` is on.
	pub fn new(consumer: &Device, width: NonZeroU32, height: NonZeroU32, share: Share) -> Self {
		// SAFETY: every object is made on, and destroyed before, the device and instance here, and
		// `drop` drains the device first.
		unsafe {
			let entry = ash::Entry::load().unwrap();
			let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
			let instance = entry
				.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None)
				.unwrap();
			let physical = physical(&instance, consumer);
			let family = instance
				.get_physical_device_queue_family_properties(physical)
				.iter()
				.position(|family| family.queue_flags.contains(vk::QueueFlags::COMPUTE))
				.unwrap() as u32;
			let queues = [vk::DeviceQueueCreateInfo::default()
				.queue_family_index(family)
				.queue_priorities(&[1.0])];
			let mut extensions = vec![
				ash::khr::external_memory_fd::NAME.as_ptr(),
				ash::khr::external_semaphore_fd::NAME.as_ptr(),
			];
			if share != Share::Opaque {
				extensions.extend([
					ash::ext::external_memory_dma_buf::NAME.as_ptr(),
					ash::ext::image_drm_format_modifier::NAME.as_ptr(),
					ash::ext::queue_family_foreign::NAME.as_ptr(),
				]);
			}
			let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
			let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default().synchronization2(true);
			let info = vk::DeviceCreateInfo::default()
				.queue_create_infos(&queues)
				.enabled_extension_names(&extensions)
				.push_next(&mut vulkan12)
				.push_next(&mut vulkan13);
			let device = instance.create_device(physical, &info, None).unwrap();
			let memories = instance.get_physical_device_memory_properties(physical);
			let memory_type = |bits: u32, flags| {
				(0..memories.memory_type_count)
					.find(|&i| bits & 1 << i != 0 && memories.memory_types[i as usize].property_flags.contains(flags))
					.unwrap()
			};

			let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(share.handle());
			let info = vk::ImageCreateInfo::default()
				.image_type(vk::ImageType::TYPE_2D)
				.format(FORMAT)
				.extent(vk::Extent3D {
					width: width.get(),
					height: height.get(),
					depth: 1,
				})
				.mip_levels(1)
				.array_layers(1)
				.samples(vk::SampleCountFlags::TYPE_1)
				.usage(
					vk::ImageUsageFlags::TRANSFER_DST
						| vk::ImageUsageFlags::SAMPLED
						| if share == Share::Opaque {
							vk::ImageUsageFlags::STORAGE
						} else {
							vk::ImageUsageFlags::empty()
						},
				)
				.push_next(&mut external);
			let modifier = match share {
				Share::Opaque => None,
				Share::DmaBuf(modifier) => Some([modifier]),
			};
			let mut list = vk::ImageDrmFormatModifierListCreateInfoEXT::default();
			let info = match &modifier {
				None => info.tiling(vk::ImageTiling::OPTIMAL),
				Some(modifier) => {
					list = list.drm_format_modifiers(modifier);
					info.tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
						.push_next(&mut list)
				}
			};
			let image = device.create_image(&info, None).unwrap();
			let needs = device.get_image_memory_requirements(image);
			let image_type = memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL);
			let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(share.handle());
			let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
			let info = vk::MemoryAllocateInfo::default()
				.allocation_size(needs.size)
				.memory_type_index(image_type)
				.push_next(&mut export)
				.push_next(&mut dedicated);
			let memory = device.allocate_memory(&info, None).unwrap();
			device.bind_image_memory(image, memory, 0).unwrap();

			let aspects = [
				vk::ImageAspectFlags::MEMORY_PLANE_0_EXT,
				vk::ImageAspectFlags::MEMORY_PLANE_1_EXT,
				vk::ImageAspectFlags::MEMORY_PLANE_2_EXT,
				vk::ImageAspectFlags::MEMORY_PLANE_3_EXT,
			];
			let count = match share {
				Share::Opaque => 0,
				Share::DmaBuf(modifier) => {
					let all = modifiers(consumer, width, height);
					all.iter().find(|it| it.0 == modifier).unwrap().1 as usize
				}
			};
			let planes = aspects[..count]
				.iter()
				.map(|&aspect| {
					let plane = vk::ImageSubresource::default().aspect_mask(aspect);
					let layout = device.get_image_subresource_layout(image, plane);
					DmaBufPlane {
						offset: layout.offset,
						stride: layout.row_pitch,
					}
				})
				.collect();

			let mut kind = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
			let mut export = vk::ExportSemaphoreCreateInfo::default().handle_types(OPAQUE_SEMAPHORE);
			let info = vk::SemaphoreCreateInfo::default()
				.push_next(&mut kind)
				.push_next(&mut export);
			let semaphore = device.create_semaphore(&info, None).unwrap();

			let info = vk::BufferCreateInfo::default()
				.size(u64::from(width.get()) * u64::from(height.get()) * 4)
				.usage(vk::BufferUsageFlags::TRANSFER_SRC);
			let staging = device.create_buffer(&info, None).unwrap();
			let staging_needs = device.get_buffer_memory_requirements(staging);
			let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
			let info = vk::MemoryAllocateInfo::default()
				.allocation_size(staging_needs.size)
				.memory_type_index(memory_type(staging_needs.memory_type_bits, coherent));
			let staging_memory = device.allocate_memory(&info, None).unwrap();
			device.bind_buffer_memory(staging, staging_memory, 0).unwrap();

			let info = vk::CommandPoolCreateInfo::default().queue_family_index(family);
			let pool = device.create_command_pool(&info, None).unwrap();
			let info = vk::CommandBufferAllocateInfo::default()
				.command_pool(pool)
				.command_buffer_count(1);
			let command = device.allocate_command_buffers(&info).unwrap()[0];
			let info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
			Self {
				share,
				planes,
				queue: device.get_device_queue(family, 0),
				fence: device.create_fence(&info, None).unwrap(),
				_entry: entry,
				instance,
				device,
				family,
				pool,
				command,
				image,
				memory,
				memory_type: image_type,
				size: needs.size,
				extent: (width, height),
				semaphore,
				staging,
				staging_memory,
				last: None,
			}
		}
	}

	/// What to import the image with.
	pub fn export(&self) -> ExternalImageDesc {
		let memory = ash::khr::external_memory_fd::Device::new(&self.instance, &self.device);
		let semaphore = ash::khr::external_semaphore_fd::Device::new(&self.instance, &self.device);
		let info = vk::MemoryGetFdInfoKHR::default()
			.memory(self.memory)
			.handle_type(self.share.handle());
		let semaphore_info = vk::SemaphoreGetFdInfoKHR::default()
			.semaphore(self.semaphore)
			.handle_type(OPAQUE_SEMAPHORE);
		// SAFETY: both objects were made for export, which returns a descriptor of the caller's own.
		let (fd, timeline) = unsafe {
			(
				OwnedFd::from_raw_fd(memory.get_memory_fd(&info).unwrap()),
				OwnedFd::from_raw_fd(semaphore.get_semaphore_fd(&semaphore_info).unwrap()),
			)
		};
		ExternalImageDesc {
			width: self.extent.0,
			height: self.extent.1,
			format: PixelFormat::Bgra8,
			memory: match self.share {
				Share::Opaque => ExternalMemory::OpaqueFd {
					fd,
					memory_type: self.memory_type,
					size: self.size,
				},
				Share::DmaBuf(modifier) => ExternalMemory::DmaBuf {
					fd,
					modifier,
					planes: self.planes.clone(),
				},
			},
			timeline: Some(timeline),
		}
	}

	/// Fills the image once the consumer signals the value after the last upload's, then signals
	/// `ready`. All of the waiting is the GPU's, other than for this producer's own last upload.
	pub fn upload(&mut self, bgra: &[u8], ready: u64) {
		let external = match self.share {
			Share::Opaque => vk::QUEUE_FAMILY_EXTERNAL,
			Share::DmaBuf(_) => vk::QUEUE_FAMILY_FOREIGN_EXT,
		};
		let general = vk::ImageLayout::GENERAL;
		let barrier = |old, from, to| {
			vk::ImageMemoryBarrier2::default()
				.image(self.image)
				.subresource_range(RANGE)
				.old_layout(old)
				.new_layout(general)
				.src_queue_family_index(from)
				.dst_queue_family_index(to)
		};
		let acquire = match self.last {
			None => barrier(
				vk::ImageLayout::UNDEFINED,
				vk::QUEUE_FAMILY_IGNORED,
				vk::QUEUE_FAMILY_IGNORED,
			),
			Some(_) => barrier(general, external, self.family),
		}
		.dst_stage_mask(vk::PipelineStageFlags2::COPY)
		.dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE);
		let release = barrier(general, self.family, external)
			.src_stage_mask(vk::PipelineStageFlags2::COPY)
			.src_access_mask(vk::AccessFlags2::TRANSFER_WRITE);
		let device = &self.device;
		// SAFETY: the fence shows the last upload done, which frees the command and staging buffer.
		unsafe {
			device.wait_for_fences(&[self.fence], true, u64::MAX).unwrap();
			device.reset_fences(&[self.fence]).unwrap();
			let size = bgra.len() as u64;
			let mapped = device
				.map_memory(self.staging_memory, 0, size, vk::MemoryMapFlags::empty())
				.unwrap();
			std::ptr::copy_nonoverlapping(bgra.as_ptr(), mapped.cast(), bgra.len());
			device.unmap_memory(self.staging_memory);

			device
				.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty())
				.unwrap();
			device
				.begin_command_buffer(self.command, &vk::CommandBufferBeginInfo::default())
				.unwrap();
			let dependency = |barrier: &vk::DependencyInfo<'_>| device.cmd_pipeline_barrier2(self.command, barrier);
			dependency(&vk::DependencyInfo::default().image_memory_barriers(&[acquire]));
			let region = vk::BufferImageCopy::default()
				.image_subresource(vk::ImageSubresourceLayers {
					aspect_mask: vk::ImageAspectFlags::COLOR,
					mip_level: 0,
					base_array_layer: 0,
					layer_count: 1,
				})
				.image_extent(vk::Extent3D {
					width: self.extent.0.get(),
					height: self.extent.1.get(),
					depth: 1,
				});
			device.cmd_copy_buffer_to_image(self.command, self.staging, self.image, general, &[region]);
			dependency(&vk::DependencyInfo::default().image_memory_barriers(&[release]));
			device.end_command_buffer(self.command).unwrap();

			let semaphore = |value| {
				vk::SemaphoreSubmitInfo::default()
					.semaphore(self.semaphore)
					.value(value)
					.stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
			};
			let waits = self.last.map(|last| semaphore(last + 1));
			let signals = [semaphore(ready)];
			let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(self.command)];
			let info = vk::SubmitInfo2::default()
				.wait_semaphore_infos(waits.as_slice())
				.command_buffer_infos(&commands)
				.signal_semaphore_infos(&signals);
			device.queue_submit2(self.queue, &[info], self.fence).unwrap();
		}
		self.last = Some(ready);
	}
}

impl Drop for Producer {
	fn drop(&mut self) {
		let device = &self.device;
		// SAFETY: the device is idle, and nothing uses these after.
		unsafe {
			let _ = device.device_wait_idle();
			device.destroy_buffer(self.staging, None);
			device.free_memory(self.staging_memory, None);
			device.destroy_fence(self.fence, None);
			device.destroy_command_pool(self.pool, None);
			device.destroy_semaphore(self.semaphore, None);
			device.destroy_image(self.image, None);
			device.free_memory(self.memory, None);
			device.destroy_device(None);
			self.instance.destroy_instance(None);
		}
	}
}
