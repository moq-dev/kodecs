//! Fills the encoder's NV12 images, from a buffer or by converting an external RGB image.

use crate::device::Inner;
use crate::resources::{Buffer, Image, image_barrier};
use ash::vk;

/// Copies packed NV12 of the coded size into `target`, leaving it ready to encode.
///
/// # Safety
///
/// The command is recording for the compute queue, no pending work uses `target`, and `source`
/// holds `coded`'s samples once `written`'s stage finishes.
pub(crate) unsafe fn copy(
	device: &Inner,
	command: vk::CommandBuffer,
	source: &Buffer,
	written: Option<vk::MemoryBarrier2<'_>>,
	target: &Image,
	coded: vk::Extent2D,
) {
	// The copy replaces every sample, so what the image held may go.
	let to_copy = image_barrier(target.raw)
		.old_layout(vk::ImageLayout::UNDEFINED)
		.new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
		.dst_stage_mask(vk::PipelineStageFlags2::COPY)
		.dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE);
	// The video queue waits for this one on a semaphore, which makes the write visible to it.
	let to_encode = image_barrier(target.raw)
		.old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
		.new_layout(vk::ImageLayout::VIDEO_ENCODE_SRC_KHR)
		.src_stage_mask(vk::PipelineStageFlags2::COPY)
		.src_access_mask(vk::AccessFlags2::TRANSFER_WRITE);
	let plane = |aspect, offset, extent: vk::Extent2D| {
		vk::BufferImageCopy::default()
			.buffer_offset(offset)
			.image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(aspect).layer_count(1))
			.image_extent(extent.into())
	};
	let chroma = vk::Extent2D {
		width: coded.width / 2,
		height: coded.height / 2,
	};
	let planes = [
		plane(vk::ImageAspectFlags::PLANE_0, 0, coded),
		plane(
			vk::ImageAspectFlags::PLANE_1,
			u64::from(coded.width) * u64::from(coded.height),
			chroma,
		),
	];
	let api = &device.raw;
	// SAFETY: the caller's, and the regions are exactly the image's two planes.
	unsafe {
		api.cmd_pipeline_barrier2(
			command,
			&vk::DependencyInfo::default()
				.memory_barriers(written.as_slice())
				.image_memory_barriers(&[to_copy]),
		);
		api.cmd_copy_buffer_to_image(
			command,
			source.raw,
			target.raw,
			vk::ImageLayout::TRANSFER_DST_OPTIMAL,
			&planes,
		);
		api.cmd_pipeline_barrier2(
			command,
			&vk::DependencyInfo::default().image_memory_barriers(&[to_encode]),
		);
	}
}

#[cfg(unix)]
pub(crate) use rgb::{Conversion, Pipeline};

/// The compute shader for RGB, which only external images need.
#[cfg(unix)]
pub(crate) mod rgb {
	use super::*;
	use crate::{Color, Error, check, unsupported, vk_error};
	use std::sync::Arc;

	/// `nv12.wgsl`, checked in compiled so that building needs no shader compiler.
	const SHADER: &[u8] = include_bytes!("nv12.spv");
	/// The shader's workgroup is 8 by 8 invocations, each of which writes 4 by 2 samples.
	const GROUP: (u32, u32) = (32, 16);
	/// The shader's bindings, in order.
	const BINDINGS: [vk::DescriptorType; 3] = [
		vk::DescriptorType::SAMPLED_IMAGE,
		vk::DescriptorType::SAMPLER,
		vk::DescriptorType::STORAGE_BUFFER,
	];
	/// The size of the shader's `Conversion`: two pairs of `u32`, then three rows of `f32`.
	const CONSTANTS: usize = 2 * 8 + 3 * 16;

	pub(crate) fn words() -> Vec<u32> {
		SHADER
			.as_chunks()
			.0
			.iter()
			.map(|word| u32::from_le_bytes(*word))
			.collect()
	}

	/// The conversion of images to one encoder's size and colour space.
	pub(crate) struct Pipeline {
		device: Arc<Inner>,
		descriptors: vk::DescriptorSetLayout,
		layout: vk::PipelineLayout,
		sampler: vk::Sampler,
		raw: vk::Pipeline,
		coded: vk::Extent2D,
		constants: [u8; CONSTANTS],
	}

	impl Pipeline {
		pub(crate) fn new(
			device: &Arc<Inner>,
			visible: (u32, u32),
			coded: vk::Extent2D,
			color: Color,
		) -> Result<Self, Error> {
			if packed_size(coded) > u64::from(device.max_storage_buffer_range) {
				return Err(unsupported("the coded picture exceeds the device's storage buffers"));
			}
			let mut constants = [0; CONSTANTS];
			let sizes = [visible.0, visible.1, coded.width, coded.height].map(u32::to_ne_bytes);
			let rows = color.coefficients();
			let rows = rows.iter().flatten().map(|value| value.to_ne_bytes());
			for (out, value) in constants
				.as_chunks_mut::<4>()
				.0
				.iter_mut()
				.zip(sizes.into_iter().chain(rows))
			{
				*out = value;
			}
			let mut pipeline = Self {
				device: device.clone(),
				descriptors: vk::DescriptorSetLayout::null(),
				layout: vk::PipelineLayout::null(),
				sampler: vk::Sampler::null(),
				raw: vk::Pipeline::null(),
				coded,
				constants,
			};
			let bindings: [_; 3] = std::array::from_fn(|i| {
				vk::DescriptorSetLayoutBinding::default()
					.binding(i as u32)
					.descriptor_type(BINDINGS[i])
					.descriptor_count(1)
					.stage_flags(vk::ShaderStageFlags::COMPUTE)
			});
			let api = &device.raw;
			// SAFETY: the layout holds the shader's bindings and constants, and `pipeline` owns each
			// object as soon as it exists.
			unsafe {
				pipeline.descriptors = check(
					"create conversion bindings",
					api.create_descriptor_set_layout(
						&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
						None,
					),
				)?;
				let ranges = [vk::PushConstantRange::default()
					.stage_flags(vk::ShaderStageFlags::COMPUTE)
					.size(CONSTANTS as u32)];
				pipeline.layout = check(
					"create a conversion layout",
					api.create_pipeline_layout(
						&vk::PipelineLayoutCreateInfo::default()
							.set_layouts(std::slice::from_ref(&pipeline.descriptors))
							.push_constant_ranges(&ranges),
						None,
					),
				)?;
				let clamp = vk::SamplerAddressMode::CLAMP_TO_EDGE;
				pipeline.sampler = check(
					"create a sampler",
					api.create_sampler(
						&vk::SamplerCreateInfo::default()
							.mag_filter(vk::Filter::LINEAR)
							.min_filter(vk::Filter::LINEAR)
							.address_mode_u(clamp)
							.address_mode_v(clamp)
							.address_mode_w(clamp),
						None,
					),
				)?;
				let shader = check(
					"create the conversion shader",
					api.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words()), None),
				)?;
				let info = vk::ComputePipelineCreateInfo::default()
					.stage(
						vk::PipelineShaderStageCreateInfo::default()
							.stage(vk::ShaderStageFlags::COMPUTE)
							.module(shader)
							.name(c"convert"),
					)
					.layout(pipeline.layout);
				let created = api.create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
				api.destroy_shader_module(shader, None);
				// A single pipeline that failed is null.
				pipeline.raw = created.map_err(|(_, error)| vk_error("create the conversion pipeline", error))?[0];
			}
			Ok(pipeline)
		}

		/// What one job's conversions write to.
		pub(crate) fn conversion(&self) -> Result<Conversion, Error> {
			let packed = Buffer::new(
				&self.device,
				&vk::BufferCreateInfo::default()
					.size(packed_size(self.coded))
					.usage(vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_SRC),
				&[vk::MemoryPropertyFlags::DEVICE_LOCAL],
			)?;
			let sizes = BINDINGS.map(|kind| vk::DescriptorPoolSize::default().ty(kind).descriptor_count(1));
			let api = &self.device.raw;
			// SAFETY: the pool has one descriptor for each binding of its one set.
			unsafe {
				let pool = check(
					"create a descriptor pool",
					api.create_descriptor_pool(
						&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes),
						None,
					),
				)?;
				let mut conversion = Conversion {
					device: self.device.clone(),
					pool,
					set: vk::DescriptorSet::null(),
					packed,
				};
				conversion.set = check(
					"allocate conversion bindings",
					api.allocate_descriptor_sets(
						&vk::DescriptorSetAllocateInfo::default()
							.descriptor_pool(pool)
							.set_layouts(std::slice::from_ref(&self.descriptors)),
					),
				)?[0];
				Ok(conversion)
			}
		}

		/// Converts and scales `source` into `target`, leaving it ready to encode.
		///
		/// # Safety
		///
		/// The command is recording for the compute queue, no pending work uses `conversion` or
		/// `target`, and `source` is in `GENERAL` layout on that queue when this runs.
		pub(crate) unsafe fn record(
			&self,
			command: vk::CommandBuffer,
			conversion: &Conversion,
			source: &Image,
			target: &Image,
		) {
			let packed = &conversion.packed;
			let image = [vk::DescriptorImageInfo::default()
				.image_view(source.view)
				.image_layout(vk::ImageLayout::GENERAL)];
			let sampler = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
			let buffer = [vk::DescriptorBufferInfo::default()
				.buffer(packed.raw)
				.range(packed.size)];
			let write = |i: usize| {
				vk::WriteDescriptorSet::default()
					.dst_set(conversion.set)
					.dst_binding(i as u32)
					.descriptor_type(BINDINGS[i])
			};
			let writes = [
				write(0).image_info(&image),
				write(1).image_info(&sampler),
				write(2).buffer_info(&buffer),
			];
			let written = vk::MemoryBarrier2::default()
				.src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
				.src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
				.dst_stage_mask(vk::PipelineStageFlags2::COPY)
				.dst_access_mask(vk::AccessFlags2::TRANSFER_READ);
			let compute = vk::PipelineBindPoint::COMPUTE;
			let api = &self.device.raw;
			// SAFETY: the caller's, and the groups cover the coded picture, past which the shader
			// writes nothing.
			unsafe {
				api.update_descriptor_sets(&writes, &[]);
				api.cmd_bind_pipeline(command, compute, self.raw);
				api.cmd_bind_descriptor_sets(command, compute, self.layout, 0, &[conversion.set], &[]);
				api.cmd_push_constants(command, self.layout, vk::ShaderStageFlags::COMPUTE, 0, &self.constants);
				api.cmd_dispatch(
					command,
					self.coded.width.div_ceil(GROUP.0),
					self.coded.height.div_ceil(GROUP.1),
					1,
				);
				copy(&self.device, command, packed, Some(written), target, self.coded);
			}
		}
	}

	impl Drop for Pipeline {
		fn drop(&mut self) {
			let api = &self.device.raw;
			// SAFETY: the encoder drained the work using the pipeline, or its setup failed.
			unsafe {
				api.destroy_pipeline(self.raw, None);
				api.destroy_sampler(self.sampler, None);
				api.destroy_pipeline_layout(self.layout, None);
				api.destroy_descriptor_set_layout(self.descriptors, None);
			}
		}
	}

	pub(crate) struct Conversion {
		device: Arc<Inner>,
		pool: vk::DescriptorPool,
		set: vk::DescriptorSet,
		packed: Buffer,
	}

	impl Drop for Conversion {
		fn drop(&mut self) {
			// SAFETY: the job drained the work using the set.
			unsafe { self.device.raw.destroy_descriptor_pool(self.pool, None) };
		}
	}
}

/// The bytes of packed NV12 of the coded size.
pub(crate) fn packed_size(coded: vk::Extent2D) -> u64 {
	u64::from(coded.width) * u64::from(coded.height) * 3 / 2
}
