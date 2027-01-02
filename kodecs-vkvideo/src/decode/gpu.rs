//! Vulkan resources for one sequence. A timeline orders decode -> copy -> next decode,
//! including when the driver uses a single image for both DPB and output.

use super::*;
use ash::vk::Handle;
use vk::{AccessFlags2 as Access, ImageLayout as Layout, ImageUsageFlags as Usage, PipelineStageFlags2 as Stage};

const DPB: Usage = Usage::VIDEO_DECODE_DPB_KHR;
const OUTPUT: Usage = Usage::from_raw(Usage::VIDEO_DECODE_DST_KHR.as_raw() | Usage::TRANSFER_SRC.as_raw());
const COHERENT: vk::MemoryPropertyFlags = vk::MemoryPropertyFlags::from_raw(
	vk::MemoryPropertyFlags::HOST_VISIBLE.as_raw() | vk::MemoryPropertyFlags::HOST_COHERENT.as_raw(),
);

fn profile<T>(codec: Codec, id: u32, use_profile: impl FnOnce(&vk::VideoProfileInfoKHR<'_>) -> T) -> T {
	let base = vk::VideoProfileInfoKHR::default()
		.video_codec_operation(decode_operation(codec))
		.chroma_subsampling(vk::VideoChromaSubsamplingFlagsKHR::TYPE_420)
		.luma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8)
		.chroma_bit_depth(vk::VideoComponentBitDepthFlagsKHR::TYPE_8);
	match codec {
		Codec::H264 => use_profile(
			&base.push_next(
				&mut vk::VideoDecodeH264ProfileInfoKHR::default()
					.std_profile_idc(id)
					.picture_layout(vk::VideoDecodeH264PictureLayoutFlagsKHR::PROGRESSIVE),
			),
		),
		Codec::H265 => {
			use_profile(&base.push_next(&mut vk::VideoDecodeH265ProfileInfoKHR::default().std_profile_idc(id)))
		}
	}
}

struct Caps {
	portable: api::DecodeCaps,
	header: vk::ExtensionProperties,
}

pub(crate) fn probe(instance: &Instance, physical: vk::PhysicalDevice, codec: Codec) -> Result<(), Error> {
	let main = match codec {
		Codec::H264 => crate::codec::H264_PROFILE,
		Codec::H265 => crate::codec::H265_PROFILE,
	};
	profile(codec, main, |p| capabilities(instance, physical, codec, p)).map(|_| ())
}

fn capabilities(
	instance: &Instance,
	physical: vk::PhysicalDevice,
	codec: Codec,
	profile: &vk::VideoProfileInfoKHR<'_>,
) -> Result<Caps, Error> {
	let api = ash::khr::video_queue::Instance::new(&instance.entry, &instance.raw);
	let mut decode = vk::VideoDecodeCapabilitiesKHR::default();
	let mut avc = vk::VideoDecodeH264CapabilitiesKHR::default();
	let mut hevc = vk::VideoDecodeH265CapabilitiesKHR::default();
	let base = vk::VideoCapabilitiesKHR::default().push_next(&mut decode);
	let mut caps = match codec {
		Codec::H264 => base.push_next(&mut avc),
		Codec::H265 => base.push_next(&mut hevc),
	};
	// SAFETY: the profile and both output structures are for the requested codec.
	match unsafe { (api.fp().get_physical_device_video_capabilities_khr)(physical, profile, &mut caps) } {
		vk::Result::SUCCESS => {}
		error @ (vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR
		| vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR
		| vk::Result::ERROR_VIDEO_PICTURE_LAYOUT_NOT_SUPPORTED_KHR
		| vk::Result::ERROR_VIDEO_PROFILE_CODEC_NOT_SUPPORTED_KHR) => {
			return Err(unsupported(format!("{codec:?} decode profile: {error}")));
		}
		error => return Err(vk_error("query decode capabilities", error)),
	}
	let (max_references, alignment) = crate::api::check_decode_caps(
		caps.max_active_reference_pictures,
		caps.max_dpb_slots,
		caps.min_bitstream_buffer_size_alignment,
	)
	.map_err(decode_error)?;
	let (min, max) = (caps.min_coded_extent, caps.max_coded_extent);
	let header = caps.std_header_version;
	let max_level = match codec {
		Codec::H264 => avc.max_level_idc,
		Codec::H265 => hevc.max_level_idc,
	};
	let profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(profile));
	let check = |usage| VideoSession::format(instance, physical, profiles, usage);
	let distinct = decode
		.flags
		.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT);
	let coincident = decode
		.flags
		.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE);
	let distinct_output = if distinct {
		match check(DPB).and_then(|()| check(OUTPUT)) {
			Ok(()) => true,
			Err(Error::Unsupported(_)) if coincident => false,
			Err(error) => return Err(error),
		}
	} else if coincident {
		false
	} else {
		return Err(unsupported("neither distinct nor coincident decode output"));
	};
	if !distinct_output {
		check(DPB | OUTPUT)?;
	}
	Ok(Caps {
		portable: crate::api::DecodeCaps {
			min_width: min.width,
			min_height: min.height,
			max_width: max.width,
			max_height: max.height,
			max_level,
			max_references,
			alignment,
			distinct_output,
		},
		header,
	})
}

#[derive(Default)]
pub(super) struct Session(Option<Resources>);

pub(super) struct Resources {
	video: VideoSession,
	format: api::DecodeFormat,
	alignment: u64,
	dpb: Image,
	output: Option<Image>,
	input: Option<Buffer>,
	readback: Buffer,
	decode: Command,
	copy: Command,
	timeline: vk::Semaphore,
	fence: vk::Fence,
	query: vk::QueryPool,
	state: api::DecodeTimeline,
}

impl Session {
	pub(super) fn obtain(
		&mut self,
		device: &Arc<Inner>,
		format: api::DecodeFormat,
		restart: bool,
	) -> Result<&mut Resources, Error> {
		let current = self.0.as_ref().map(|s| s.format);
		match api::decode_session_action(current, format, restart).map_err(decode_error)? {
			api::DecodeSessionAction::Reuse => {}
			api::DecodeSessionAction::Recreate => {
				*self = Self::default();
				let codec = codec_from_core(format.codec);
				self.0 = Some(profile(codec, format.profile, |p| Resources::new(device, format, p))?);
			}
		}
		Ok(self.0.as_mut().expect("created above"))
	}
}

impl Resources {
	fn new(device: &Arc<Inner>, format: api::DecodeFormat, p: &vk::VideoProfileInfoKHR<'_>) -> Result<Self, Error> {
		let codec = codec_from_core(format.codec);
		let caps = capabilities(&device.instance, device.physical, codec, p)?;
		let (slots, size) = api::check_decode_format_caps(format, caps.portable).map_err(|_| {
			unsupported(format!(
				"{} cannot decode {format:?} (extent {}x{}..={}x{}, at most {} references, Standard Video level {})",
				device.name,
				caps.portable.min_width,
				caps.portable.min_height,
				caps.portable.max_width,
				caps.portable.max_height,
				caps.portable.max_references,
				caps.portable.max_level
			))
		})?;
		let coded = vk::Extent2D {
			width: format.coded_width,
			height: format.coded_height,
		};
		let info = vk::VideoSessionCreateInfoKHR::default()
			.queue_family_index(device.decode.family)
			.video_profile(p)
			.picture_format(NV12)
			.reference_picture_format(NV12)
			.max_coded_extent(coded)
			.max_dpb_slots(slots)
			.max_active_reference_pictures(format.references)
			.std_header_version(&caps.header);
		let video = VideoSession::new(device, &info)?;
		let image = |usage: Usage, layers| {
			let mut profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(p));
			let families = [device.decode.family, device.compute.family];
			let mut info = vk::ImageCreateInfo::default()
				.image_type(vk::ImageType::TYPE_2D)
				.format(NV12)
				.extent(coded.into())
				.mip_levels(1)
				.array_layers(layers)
				.samples(vk::SampleCountFlags::TYPE_1)
				.tiling(vk::ImageTiling::OPTIMAL)
				.usage(usage)
				.push_next(&mut profiles);
			if usage.contains(Usage::TRANSFER_SRC) && families[0] != families[1] {
				info = info
					.sharing_mode(vk::SharingMode::CONCURRENT)
					.queue_family_indices(&families);
			}
			Image::new(device, &info)
		};
		let dpb = image(
			if caps.portable.distinct_output {
				DPB
			} else {
				DPB | OUTPUT
			},
			slots,
		)?;
		let output = caps.portable.distinct_output.then(|| image(OUTPUT, 1)).transpose()?;
		let readback = Buffer::new(
			device,
			&vk::BufferCreateInfo::default()
				.size(size)
				.usage(vk::BufferUsageFlags::TRANSFER_DST),
			&[COHERENT | vk::MemoryPropertyFlags::HOST_CACHED, COHERENT],
		)?;
		let mut s = Self {
			video,
			format,
			alignment: caps.portable.alignment,
			dpb,
			output,
			input: None,
			readback,
			decode: Command::new(device, device.decode.family)?,
			copy: Command::new(device, device.compute.family)?,
			timeline: vk::Semaphore::null(),
			fence: vk::Fence::null(),
			query: vk::QueryPool::null(),
			state: api::DecodeTimeline::new(),
		};
		let mut timeline = vk::SemaphoreTypeCreateInfo::default().semaphore_type(vk::SemaphoreType::TIMELINE);
		// SAFETY: the device has timeline semaphores and the query is enabled only on a status-capable family.
		unsafe {
			s.timeline = check(
				"create decode timeline",
				device
					.raw
					.create_semaphore(&vk::SemaphoreCreateInfo::default().push_next(&mut timeline), None),
			)?;
			s.fence = check(
				"create readback fence",
				device.raw.create_fence(&vk::FenceCreateInfo::default(), None),
			)?;
			if device.decode_status {
				let info = vk::QueryPoolCreateInfo {
					p_next: std::ptr::from_ref(p).cast(),
					..Default::default()
				}
				.query_type(vk::QueryType::RESULT_STATUS_ONLY_KHR)
				.query_count(1);
				s.query = check("create decode status query", device.raw.create_query_pool(&info, None))?;
			}
		}
		Ok(s)
	}

	pub(super) fn parameters(
		&mut self,
		sets: &mut impl vk::ExtendsVideoSessionParametersCreateInfoKHR,
	) -> Result<(), Error> {
		let info = vk::VideoSessionParametersCreateInfoKHR::default()
			.video_session(self.video.raw)
			.push_next(sets);
		self.video.set_parameters(&info)
	}

	fn upload(&mut self, bytes: &[u8]) -> Result<u64, Error> {
		let size = api::check_upload_size(bytes.len() as u64, self.alignment, isize::MAX as u64)
			.ok_or_else(|| unsupported("aligned decode bitstream exceeds the host slice limit"))?;
		if self.input.as_ref().is_none_or(|b| b.size < size) {
			let codec = codec_from_core(self.format.codec);
			self.input = Some(profile(codec, self.format.profile, |p| {
				let mut profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(p));
				let info = vk::BufferCreateInfo::default()
					.size(size)
					.usage(vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
					.push_next(&mut profiles);
				Buffer::new(&self.video.device, &info, &[COHERENT])
			})?);
		}
		let input = self.input.as_mut().expect("allocated above");
		// SAFETY: coherent memory. The preceding decode was fenced before reuse.
		unsafe {
			input.write(|out| {
				let (data, pad) = out[..size as usize].split_at_mut(bytes.len());
				for (dst, &src) in data.iter_mut().zip(bytes) {
					dst.write(src);
				}
				pad.fill(std::mem::MaybeUninit::new(0));
			})?;
		}
		Ok(size)
	}

	pub(super) fn picture<T: vk::ExtendsVideoReferenceSlotInfoKHR>(
		&mut self,
		bytes: &[u8],
		timestamp: u64,
		layer: u8,
		setup: &mut T,
		references: &mut [(u8, T)],
		codec: &mut impl vk::ExtendsVideoDecodeInfoKHR,
	) -> Result<DecodedFrame, Error> {
		let size = self.upload(bytes)?;
		let mut data = Vec::new();
		data.try_reserve_exact(self.readback.size as usize)?;
		let coded = vk::Extent2D {
			width: self.format.coded_width,
			height: self.format.coded_height,
		};
		let resource = |view, layer: u8| {
			vk::VideoPictureResourceInfoKHR::default()
				.coded_extent(coded)
				.image_view_binding(view)
				.base_array_layer(layer.into())
		};
		let current = resource(self.dpb.view, layer);
		let setup = vk::VideoReferenceSlotInfoKHR::default()
			.slot_index(layer.into())
			.picture_resource(&current)
			.push_next(setup);
		let resources: Vec<_> = references.iter().map(|(id, _)| resource(self.dpb.view, *id)).collect();
		let mut slots = Vec::with_capacity(references.len() + 1);
		for ((id, info), res) in references.iter_mut().zip(&resources) {
			slots.push(
				vk::VideoReferenceSlotInfoKHR::default()
					.slot_index((*id).into())
					.picture_resource(res)
					.push_next(info),
			);
		}
		slots.push(
			vk::VideoReferenceSlotInfoKHR::default()
				.slot_index(-1)
				.picture_resource(&current),
		);
		let begin = vk::VideoBeginCodingInfoKHR::default()
			.video_session(self.video.raw)
			.video_session_parameters(self.video.parameters)
			.reference_slots(&slots);
		let (output, index, layout) = match &self.output {
			Some(image) => (image, 0, Layout::VIDEO_DECODE_DST_KHR),
			None => (&self.dpb, layer, Layout::VIDEO_DECODE_DPB_KHR),
		};
		let decode = vk::VideoDecodeInfoKHR::default()
			.src_buffer(self.input.as_ref().expect("uploaded").raw)
			.src_buffer_range(size)
			.dst_picture_resource(resource(output.view, index))
			.setup_reference_slot(&setup)
			.reference_slots(&slots[..slots.len() - 1])
			.push_next(codec);
		let device = &self.video.device;
		let api = &device.raw;
		let fp = device.video_queue.fp();
		let query = self.query;
		let first = self.state.is_first();
		// SAFETY: no pending work. The arrays and chains above live through recording. The
		// session owns all referenced objects until submit has drained both commands.
		unsafe {
			self.decode.record(|cmd| {
				if first {
					let transition = |image, layers, layout| {
						image_barrier(image)
							.subresource_range(vk::ImageSubresourceRange {
								layer_count: layers,
								..RANGE
							})
							.new_layout(layout)
							.dst_stage_mask(Stage::VIDEO_DECODE_KHR)
							.dst_access_mask(Access::VIDEO_DECODE_READ_KHR | Access::VIDEO_DECODE_WRITE_KHR)
					};
					let mut barriers = vec![transition(
						self.dpb.raw,
						self.format.references + 1,
						Layout::VIDEO_DECODE_DPB_KHR,
					)];
					if let Some(image) = &self.output {
						barriers.push(transition(image.raw, 1, layout));
					}
					api.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&barriers));
				}
				if !query.is_null() {
					api.cmd_reset_query_pool(cmd, query, 0, 1);
				}
				(fp.cmd_begin_video_coding_khr)(cmd, &begin);
				if first {
					(fp.cmd_control_video_coding_khr)(
						cmd,
						&vk::VideoCodingControlInfoKHR::default().flags(vk::VideoCodingControlFlagsKHR::RESET),
					);
				}
				if !query.is_null() {
					api.cmd_begin_query(cmd, query, 0, vk::QueryControlFlags::empty());
				}
				(device.decode_queue.fp().cmd_decode_video_khr)(cmd, &decode);
				if !query.is_null() {
					api.cmd_end_query(cmd, query, 0);
				}
				(fp.cmd_end_video_coding_khr)(cmd, &vk::VideoEndCodingInfoKHR::default());
			})?;
			self.copy.record(|cmd| {
				let barrier = image_barrier(output.raw).subresource_range(vk::ImageSubresourceRange {
					base_array_layer: index.into(),
					..RANGE
				});
				let to_copy = barrier
					.old_layout(layout)
					.new_layout(Layout::TRANSFER_SRC_OPTIMAL)
					.dst_stage_mask(Stage::COPY)
					.dst_access_mask(Access::TRANSFER_READ);
				api.cmd_pipeline_barrier2(cmd, &vk::DependencyInfo::default().image_memory_barriers(&[to_copy]));
				let regions = planes(self.format, index);
				api.cmd_copy_image_to_buffer(
					cmd,
					output.raw,
					Layout::TRANSFER_SRC_OPTIMAL,
					self.readback.raw,
					&regions,
				);
				let restore = barrier
					.old_layout(Layout::TRANSFER_SRC_OPTIMAL)
					.new_layout(layout)
					.src_stage_mask(Stage::COPY)
					.src_access_mask(Access::TRANSFER_READ);
				let host = vk::MemoryBarrier2::default()
					.src_stage_mask(Stage::COPY)
					.src_access_mask(Access::TRANSFER_WRITE)
					.dst_stage_mask(Stage::HOST)
					.dst_access_mask(Access::HOST_READ);
				api.cmd_pipeline_barrier2(
					cmd,
					&vk::DependencyInfo::default()
						.image_memory_barriers(&[restore])
						.memory_barriers(&[host]),
				);
			})?;
		}
		self.submit()?;
		// SAFETY: both commands have finished. The two regions exactly cover this coherent buffer.
		unsafe {
			self.readback
				.read(0, self.readback.size, |pixels| data.extend_from_slice(pixels))?;
		}
		Ok(DecodedFrame {
			timestamp,
			width: self.format.width,
			height: self.format.height,
			data: data.into(),
		})
	}

	fn submit(&mut self) -> Result<(), Error> {
		let device = &self.video.device;
		let api = &device.raw;
		let (prev_val, decoded_val, done) = self.state.plan_submit().map_err(decode_error)?;
		let decoded = (self.timeline, decoded_val);
		let previous = prev_val.map(|v| (self.timeline, v));
		// SAFETY: both commands are recorded. Once the first submission succeeds, every error
		// destroys this session through Drop, which drains the queues before any owner drops.
		unsafe {
			check("reset readback fence", api.reset_fences(&[self.fence]))?;
			// A device-lost submission can still own the command. Other failed
			// submissions leave the queue unchanged (Vulkan, Lost Device).
			let submitted = |result: &Result<(), Error>| {
				result.is_ok()
					|| matches!(result, Err(Error::Vulkan { code, .. }) if *code == vk::Result::ERROR_DEVICE_LOST.as_raw())
			};
			let decode = device
				.decode
				.submit(device, self.decode.raw, previous, Some(decoded), vk::Fence::null());
			self.state.on_decode_submit(submitted(&decode), decoded.1);
			decode?;
			let copy = device.compute.submit(
				device,
				self.copy.raw,
				Some(decoded),
				Some((self.timeline, done)),
				self.fence,
			);
			self.state.on_copy_submit(submitted(&copy));
			copy?;
			check(
				"wait for decoded pixels",
				api.wait_for_fences(&[self.fence], true, u64::MAX),
			)?;
			self.state.on_complete(done);
			if !self.query.is_null() {
				let mut result = [0i32];
				check(
					"read decode status",
					api.get_query_pool_results(
						self.query,
						0,
						&mut result,
						vk::QueryResultFlags::WAIT | vk::QueryResultFlags::WITH_STATUS_KHR,
					),
				)?;
				if result[0] != vk::QueryResultStatusKHR::COMPLETE.as_raw() {
					return Err(Error::DecodeStatus { status: result[0] });
				}
			}
		}
		Ok(())
	}
}

fn planes(format: api::DecodeFormat, layer: u8) -> [vk::BufferImageCopy; 2] {
	let p = api::decode_planes(format, layer).expect("validated decode crop offsets fit i32");
	let plane = |aspect, offset, x, y, width, height| {
		vk::BufferImageCopy::default()
			.buffer_offset(offset)
			.image_subresource(
				vk::ImageSubresourceLayers::default()
					.aspect_mask(aspect)
					.base_array_layer(p.layer)
					.layer_count(1),
			)
			.image_offset(vk::Offset3D { x, y, z: 0 })
			.image_extent(vk::Extent3D {
				width,
				height,
				depth: 1,
			})
	};
	[
		plane(vk::ImageAspectFlags::PLANE_0, 0, p.y_x, p.y_y, p.y_width, p.y_height),
		plane(
			vk::ImageAspectFlags::PLANE_1,
			p.uv_offset,
			p.uv_x,
			p.uv_y,
			p.uv_width,
			p.uv_height,
		),
	]
}

impl Drop for Session {
	fn drop(&mut self) {
		let Some(resources) = self.0.take() else { return };
		let device = &resources.video.device;
		// Copy waits on decode. Drain the last submitted queue, or wait on
		// the last signal if the driver cannot perform a queue-wide wait.
		let result = match resources.state.pending {
			api::DecodePending::Idle => return,
			api::DecodePending::Decode(value) => {
				if device.decode.wait_idle(device) {
					return;
				}
				let wait = vk::SemaphoreWaitInfo::default()
					.semaphores(std::slice::from_ref(&resources.timeline))
					.values(std::slice::from_ref(&value));
				// SAFETY: decode signals this timeline at ALL_COMMANDS.
				unsafe { device.raw.wait_semaphores(&wait, u64::MAX) }
			}
			api::DecodePending::Copy => {
				if device.compute.wait_idle(device) {
					return;
				}
				// SAFETY: the copy submission owns this fence. Its signal comes
				// after the timeline signal (VUID-vkDestroyFence-fence-01120).
				unsafe { device.raw.wait_for_fences(&[resources.fence], true, u64::MAX) }
			}
		};
		if !matches!(result, Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST)) {
			// Neither wait can establish completion. The GPU may still access these owners.
			std::mem::forget(resources);
			tracing::error!("Vulkan could not establish decode completion after both waits");
		}
	}
}

impl Drop for Resources {
	fn drop(&mut self) {
		let device = &self.video.device;
		// SAFETY: no command on either queue can still use these handles.
		unsafe {
			device.raw.destroy_fence(self.fence, None);
			device.raw.destroy_semaphore(self.timeline, None);
			device.raw.destroy_query_pool(self.query, None);
		}
	}
}
