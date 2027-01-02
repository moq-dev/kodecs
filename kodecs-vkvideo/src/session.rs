//! The Vulkan Video session: its objects, and the commands that encode a picture.

use crate::codec::{self, Capabilities, Coded, Level, Planned, Stream};
use crate::device::Inner;
use crate::resources::{Buffer, Image, RANGE, image_barrier};
use crate::{Codec, Config, Error, Qp, api, check, unsupported, vk_error};
use ash::vk;
use bytes::Bytes;
use std::sync::Arc;

pub(crate) const NV12: vk::Format = vk::Format::G8_B8R8_2PLANE_420_UNORM;
const INPUT: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
	vk::ImageUsageFlags::VIDEO_ENCODE_SRC_KHR.as_raw() | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);
const FEEDBACK: vk::VideoEncodeFeedbackFlagsKHR = vk::VideoEncodeFeedbackFlagsKHR::from_raw(
	vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BUFFER_OFFSET.as_raw()
		| vk::VideoEncodeFeedbackFlagsKHR::BITSTREAM_BYTES_WRITTEN.as_raw(),
);
/// The picture being written, and the one it predicts from.
const DPB_SLOTS: u32 = 2;

/// Both directions share ownership and memory binding of the Vulkan session.
pub(crate) struct VideoSession {
	pub(crate) device: Arc<Inner>,
	pub(crate) raw: vk::VideoSessionKHR,
	pub(crate) parameters: vk::VideoSessionParametersKHR,
	memory: Vec<vk::DeviceMemory>,
}

pub(crate) struct Session {
	video: VideoSession,
	codec: Codec,
	pub(crate) coded: vk::Extent2D,
	pub(crate) level: Level,
	/// The lower of the device's and the level's.
	pub(crate) max_bitrate: u64,
	pub(crate) qp: Qp,
	/// The parameter sets every IDR picture begins with.
	pub(crate) headers: Bytes,
	bitstream_size: u64,
	/// One layer for each slot.
	dpb: Option<Image>,
}

fn vk_check(operation: &'static str, result: vk::Result) -> Result<(), Error> {
	if result == vk::Result::SUCCESS {
		Ok(())
	} else {
		Err(vk_error(operation, result))
	}
}

impl Session {
	/// Creates a session, and the stream it encodes, calling `reserve` after capability and
	/// queue-depth validation and before allocating any Vulkan objects.
	pub(crate) fn new(
		device: &Arc<Inner>,
		config: &Config,
		reserve: impl FnOnce() -> Result<(), Error>,
	) -> Result<(Self, Stream), Error> {
		codec::profile(config.codec, |profile| {
			Self::with_profile(device, config, profile, reserve)
		})
	}

	fn with_profile(
		device: &Arc<Inner>,
		config: &Config,
		profile: &vk::VideoProfileInfoKHR<'_>,
		reserve: impl FnOnce() -> Result<(), Error>,
	) -> Result<(Self, Stream), Error> {
		let mut encode = vk::VideoEncodeCapabilitiesKHR::default();
		let mut capabilities = Capabilities::new(config.codec);
		let mut caps = capabilities
			.chain(vk::VideoCapabilitiesKHR::default())
			.push_next(&mut encode);
		let instance = ash::khr::video_queue::Instance::new(&device.instance.entry, &device.instance.raw);
		// SAFETY: the profile and the capabilities chain the structures of the same codec.
		match unsafe { (instance.fp().get_physical_device_video_capabilities_khr)(device.physical, profile, &mut caps) }
		{
			vk::Result::SUCCESS => {}
			error @ (vk::Result::ERROR_VIDEO_PROFILE_OPERATION_NOT_SUPPORTED_KHR
			| vk::Result::ERROR_VIDEO_PROFILE_FORMAT_NOT_SUPPORTED_KHR
			| vk::Result::ERROR_VIDEO_PICTURE_LAYOUT_NOT_SUPPORTED_KHR
			| vk::Result::ERROR_VIDEO_PROFILE_CODEC_NOT_SUPPORTED_KHR) => {
				return Err(unsupported(format!(
					"the device does not encode 8-bit 4:2:0 {:?} Main: {error}",
					config.codec
				)));
			}
			error => return Err(vk_error("query encode capabilities", error)),
		}
		let access = caps.picture_access_granularity;
		let (min, max) = (caps.min_coded_extent, caps.max_coded_extent);
		let header_version = caps.std_header_version;
		let dpb_slots = caps.max_dpb_slots;
		let active_references = caps.max_active_reference_pictures;
		let alignment = caps.min_bitstream_buffer_size_alignment;
		let granularity = encode.encode_input_picture_granularity;
		let supports_cbr = encode
			.rate_control_modes
			.contains(vk::VideoEncodeRateControlModeFlagsKHR::CBR);
		let max_rate_control_layers = encode.max_rate_control_layers;
		let supports_feedback = encode.supported_encode_feedback_flags.contains(FEEDBACK);
		let max_bitrate = encode.max_bitrate;
		let common = capabilities.common();
		let plan = api::encode_session_plan(
			api::EncodeCaps {
				min_width: min.width,
				min_height: min.height,
				max_width: max.width,
				max_height: max.height,
				access_width: access.width,
				access_height: access.height,
				input_width: granularity.width,
				input_height: granularity.height,
				dpb_slots,
				active_references,
				l0_references: common.references,
				alignment,
				supports_cbr,
				max_rate_control_layers,
				supports_feedback,
				requires_gop_remaining: common.requires_gop_remaining,
				min_qp: common.qp.0,
				max_qp: common.qp.1,
				max_bitrate,
				max_level: common.max_level,
				max_memory_allocations: device.max_memory_allocation_count,
				max_device_local_heap: device.max_heap_bytes(vk::MemoryPropertyFlags::DEVICE_LOCAL),
				max_host_visible_heap: device
					.max_heap_bytes(vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT),
			},
			api::EncodeRequest {
				codec: config.codec.to_core(),
				width: config.width.get(),
				height: config.height.get(),
				fps_num: config.framerate.numerator.get(),
				fps_den: config.framerate.denominator.get(),
				bitrate: config.rate_control.bitrate.get(),
				qp: config.rate_control.qp.map(|it| (it.min(), it.max())),
				host_limit: isize::MAX as u64,
				queue_depth: config.queue_depth.get(),
			},
		)
		.map_err(|error| match error {
			api::SessionSetupError::Extent => {
				unsupported(format!("the device codes pictures up to {}x{}", max.width, max.height))
			}
			api::SessionSetupError::NoCbr => unsupported("the device has no constant-bitrate control"),
			api::SessionSetupError::NoFeedback => unsupported("the device does not report where a picture's bytes are"),
			api::SessionSetupError::NoReferences => unsupported("the device cannot predict from a previous picture"),
			api::SessionSetupError::RequiresGopRemaining => {
				unsupported("the device must know each group of pictures ahead of time")
			}
			api::SessionSetupError::DeviceQp => unsupported("QP range must be 0..=51 with min <= max"),
			api::SessionSetupError::QpOutOfRange(lo, hi) => {
				unsupported(format!("the device's QP range is {lo}..={hi}"))
			}
			api::SessionSetupError::BitrateExceedsDevice => unsupported(format!(
				"the device encodes up to {} bits per second",
				encode.max_bitrate
			)),
			api::SessionSetupError::LevelExceedsDevice => {
				unsupported("the stream needs a higher codec level than the device encodes")
			}
			api::SessionSetupError::BitstreamExceedsHost(size) => unsupported(format!(
				"the aligned bitstream buffer of {size} bytes exceeds the host slice limit"
			)),
			api::SessionSetupError::InvalidQueueDepth => unsupported("queue depth must be at least 1"),
			api::SessionSetupError::QueueDepthExceedsDevice(cap) => unsupported(format!(
				"queue depth {} exceeds the device's allocation limit (at most {cap})",
				config.queue_depth
			)),
			api::SessionSetupError::QueueDepthExceedsMemory(cap) => unsupported(format!(
				"queue depth {} exceeds the device's memory capacity (at most {cap})",
				config.queue_depth
			)),
		})?;
		reserve()?;
		let coded = vk::Extent2D {
			width: plan.coded_width,
			height: plan.coded_height,
		};
		let level = Level {
			idc: plan.level.idc,
			max_bitrate: plan.level.max_bitrate,
		};
		let std_level = plan.level.index;
		let qp = Qp::new(plan.min_qp, plan.max_qp)?;
		let stream = capabilities.stream(config, coded, level)?;
		let bitstream_size = plan.bitstream_size;
		let profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(profile));
		VideoSession::format(&device.instance, device.physical, profiles, INPUT)?;
		VideoSession::format(
			&device.instance,
			device.physical,
			profiles,
			vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR,
		)?;
		let info = vk::VideoSessionCreateInfoKHR::default()
			.queue_family_index(device.video.family)
			.video_profile(profile)
			.picture_format(NV12)
			.reference_picture_format(NV12)
			.max_coded_extent(coded)
			.max_dpb_slots(DPB_SLOTS)
			.max_active_reference_pictures(1)
			.std_header_version(&header_version);
		let mut session = Self {
			video: VideoSession::new(device, &info)?,
			codec: config.codec,
			coded,
			level,
			max_bitrate: plan.max_bitrate,
			qp,
			headers: Bytes::new(),
			bitstream_size,
			dpb: None,
		};
		session.write_parameters(&stream, std_level)?;
		stream.verify(config, &session.headers)?;
		let info = session
			.image_info(vk::ImageUsageFlags::VIDEO_ENCODE_DPB_KHR)
			.array_layers(DPB_SLOTS);
		session.dpb = Some(Image::new(device, &info.push_next(&mut profiles.clone()))?);
		Ok((session, stream))
	}

	/// Creates the parameter sets, and reads back the bytes the driver writes them as.
	fn write_parameters(&mut self, stream: &Stream, level: u32) -> Result<(), Error> {
		let base = vk::VideoSessionParametersCreateInfoKHR::default().video_session(self.raw);
		match stream {
			Stream::H264(stream) => stream.sets(level, |sps, pps| {
				let add = vk::VideoEncodeH264SessionParametersAddInfoKHR::default()
					.std_sp_ss(std::slice::from_ref(sps))
					.std_pp_ss(std::slice::from_ref(pps));
				let mut create = vk::VideoEncodeH264SessionParametersCreateInfoKHR::default()
					.max_std_sps_count(1)
					.max_std_pps_count(1)
					.parameters_add_info(&add);
				let mut get = vk::VideoEncodeH264SessionParametersGetInfoKHR::default()
					.write_std_sps(true)
					.write_std_pps(true);
				self.create_parameters(
					&base.push_next(&mut create),
					&vk::VideoEncodeSessionParametersGetInfoKHR::default().push_next(&mut get),
				)
			})?,
			Stream::H265(stream) => stream.sets(level, |vps, sps, pps| {
				let add = vk::VideoEncodeH265SessionParametersAddInfoKHR::default()
					.std_vp_ss(std::slice::from_ref(vps))
					.std_sp_ss(std::slice::from_ref(sps))
					.std_pp_ss(std::slice::from_ref(pps));
				let mut create = vk::VideoEncodeH265SessionParametersCreateInfoKHR::default()
					.max_std_vps_count(1)
					.max_std_sps_count(1)
					.max_std_pps_count(1)
					.parameters_add_info(&add);
				let mut get = vk::VideoEncodeH265SessionParametersGetInfoKHR::default()
					.write_std_vps(true)
					.write_std_sps(true)
					.write_std_pps(true);
				self.create_parameters(
					&base.push_next(&mut create),
					&vk::VideoEncodeSessionParametersGetInfoKHR::default().push_next(&mut get),
				)
			}),
		}
	}

	fn create_parameters(
		&mut self,
		create: &vk::VideoSessionParametersCreateInfoKHR<'_>,
		get: &vk::VideoEncodeSessionParametersGetInfoKHR<'_>,
	) -> Result<(), Error> {
		let device = self.device.raw.handle();
		self.video.set_parameters(create)?;
		let read = self.device.encode_queue.fp().get_encoded_video_session_parameters_khr;
		let get = get.video_session_parameters(self.parameters);
		let mut feedback = vk::VideoEncodeSessionParametersFeedbackInfoKHR::default();
		let mut size = 0;
		// SAFETY: the parameters are live, and hold the sets `get` asks for.
		vk_check("size the parameter sets", unsafe {
			read(device, &get, &mut feedback, &mut size, std::ptr::null_mut())
		})?;
		let mut headers = vec![0u8; size];
		// SAFETY: as above, with `size` bytes to write.
		vk_check("read the parameter sets", unsafe {
			read(device, &get, &mut feedback, &mut size, headers.as_mut_ptr().cast())
		})?;
		headers.truncate(size);
		self.headers = headers.into();
		Ok(())
	}

	fn image_info(&self, usage: vk::ImageUsageFlags) -> vk::ImageCreateInfo<'static> {
		vk::ImageCreateInfo::default()
			.image_type(vk::ImageType::TYPE_2D)
			.format(NV12)
			.extent(self.coded.into())
			.mip_levels(1)
			.array_layers(1)
			.samples(vk::SampleCountFlags::TYPE_1)
			.tiling(vk::ImageTiling::OPTIMAL)
			.usage(usage)
			.initial_layout(vk::ImageLayout::UNDEFINED)
	}

	/// An image the compute queue fills and the encoder reads.
	pub(crate) fn input(&self) -> Result<Image, Error> {
		codec::profile(self.codec, |profile| {
			let mut profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(profile));
			let families = [self.device.compute.family, self.device.video.family];
			let mut info = self.image_info(INPUT).push_next(&mut profiles);
			if families[0] != families[1] {
				info = info
					.sharing_mode(vk::SharingMode::CONCURRENT)
					.queue_family_indices(&families);
			}
			Image::new(&self.device, &info)
		})
	}

	/// A buffer the encoder writes a picture to and the host reads.
	pub(crate) fn bitstream(&self) -> Result<Buffer, Error> {
		let coherent = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
		codec::profile(self.codec, |profile| {
			let mut profiles = vk::VideoProfileListInfoKHR::default().profiles(std::slice::from_ref(profile));
			let info = vk::BufferCreateInfo::default()
				.usage(vk::BufferUsageFlags::VIDEO_ENCODE_DST_KHR)
				.size(self.bitstream_size)
				.push_next(&mut profiles);
			// Uncached memory is slow to read.
			let preferences = [coherent | vk::MemoryPropertyFlags::HOST_CACHED, coherent];
			Buffer::new(&self.device, &info, &preferences)
		})
	}

	/// A query of where in its buffer a picture's bytes are. The caller destroys it.
	pub(crate) fn query(&self) -> Result<vk::QueryPool, Error> {
		codec::profile(self.codec, |profile| self.query_for(profile))
	}

	/// The [`query`](Self::query) of a profile, whose chain it leaves as it was.
	pub(crate) fn query_for(&self, profile: &vk::VideoProfileInfoKHR<'_>) -> Result<vk::QueryPool, Error> {
		// The profile is shared, and `push_next` would write to the tail of its chain, so the
		// feedback is linked ahead of it by hand.
		let feedback = vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR {
			p_next: std::ptr::from_ref(profile).cast(),
			..Default::default()
		}
		.encode_feedback_flags(FEEDBACK);
		let info = vk::QueryPoolCreateInfo {
			p_next: std::ptr::from_ref(&feedback).cast(),
			..Default::default()
		}
		.query_type(vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR)
		.query_count(1);
		// SAFETY: opening the session checked the profile and the feedback.
		check("create a feedback query", unsafe {
			self.device.raw.create_query_pool(&info, None)
		})
	}
}

impl std::ops::Deref for Session {
	type Target = VideoSession;
	fn deref(&self) -> &VideoSession {
		&self.video
	}
}

impl VideoSession {
	pub(crate) fn new(device: &Arc<Inner>, info: &vk::VideoSessionCreateInfoKHR<'_>) -> Result<Self, Error> {
		let mut raw = vk::VideoSessionKHR::null();
		// SAFETY: the driver reported this profile, extent, and these formats and slots.
		vk_check("create a video session", unsafe {
			(device.video_queue.fp().create_video_session_khr)(device.raw.handle(), info, std::ptr::null(), &mut raw)
		})?;
		let mut session = Self {
			device: device.clone(),
			raw,
			parameters: vk::VideoSessionParametersKHR::null(),
			memory: Vec::new(),
		};
		session.bind()?;
		Ok(session)
	}

	/// Install a new immutable set only after its creation succeeds. Both callers have
	/// completed all commands using the old set before changing it.
	pub(crate) fn set_parameters(&mut self, create: &vk::VideoSessionParametersCreateInfoKHR<'_>) -> Result<(), Error> {
		let mut parameters = vk::VideoSessionParametersKHR::null();
		// SAFETY: the codec-specific structures and all their pointers live through the call.
		vk_check("create session parameters", unsafe {
			(self.device.video_queue.fp().create_video_session_parameters_khr)(
				self.device.raw.handle(),
				create,
				std::ptr::null(),
				&mut parameters,
			)
		})?;
		self.destroy_parameters();
		self.parameters = parameters;
		Ok(())
	}

	fn destroy_parameters(&mut self) {
		// RADV 26.3.2 dereferences a null handle in vk_video_session_parameters_destroy.
		if self.parameters != vk::VideoSessionParametersKHR::null() {
			// SAFETY: the owner fenced all prior uses or never submitted work.
			unsafe {
				(self.device.video_queue.fp().destroy_video_session_parameters_khr)(
					self.device.raw.handle(),
					self.parameters,
					std::ptr::null(),
				);
			}
		}
	}

	/// Checks that an optimal NV12 image exists for `usage`.
	pub(crate) fn format(
		instance: &crate::device::Instance,
		physical: vk::PhysicalDevice,
		mut profiles: vk::VideoProfileListInfoKHR<'_>,
		usage: vk::ImageUsageFlags,
	) -> Result<(), Error> {
		let instance = ash::khr::video_queue::Instance::new(&instance.entry, &instance.raw);
		let query = instance.fp().get_physical_device_video_format_properties_khr;
		let info = vk::PhysicalDeviceVideoFormatInfoKHR::default()
			.image_usage(usage)
			.push_next(&mut profiles);
		let missing = || unsupported(format!("the device has no optimal NV12 image for {usage:?}"));
		let mut count = 0;
		// SAFETY: the count is writable, and the profile lives through the call.
		match unsafe { query(physical, &info, &mut count, std::ptr::null_mut()) } {
			vk::Result::SUCCESS => {}
			vk::Result::ERROR_FORMAT_NOT_SUPPORTED | vk::Result::ERROR_IMAGE_USAGE_NOT_SUPPORTED_KHR => {
				return Err(missing());
			}
			error => return Err(vk_error("count video formats", error)),
		}
		let mut formats = vec![vk::VideoFormatPropertiesKHR::default(); count as usize];
		// SAFETY: as above, with `count` initialized entries to write.
		vk_check("query video formats", unsafe {
			query(physical, &info, &mut count, formats.as_mut_ptr())
		})?;
		formats
			.iter()
			.take(count as usize)
			.find(|format| {
				format.format == NV12
					&& format.image_tiling == vk::ImageTiling::OPTIMAL
					&& format.image_type == vk::ImageType::TYPE_2D
					&& format.image_usage_flags.contains(usage)
			})
			.map(|_| ())
			.ok_or_else(missing)
	}

	fn bind(&mut self) -> Result<(), Error> {
		let api = &self.device.raw;
		let fp = self.device.video_queue.fp();
		let query = fp.get_video_session_memory_requirements_khr;
		let mut count = 0;
		// SAFETY: the session is live and the count writable.
		vk_check("count session memory", unsafe {
			query(api.handle(), self.raw, &mut count, std::ptr::null_mut())
		})?;
		let mut requirements = vec![vk::VideoSessionMemoryRequirementsKHR::default(); count as usize];
		// SAFETY: as above, with `count` initialized entries to write.
		vk_check("query session memory", unsafe {
			query(api.handle(), self.raw, &mut count, requirements.as_mut_ptr())
		})?;
		requirements.truncate(count as usize);
		let mut bindings = Vec::with_capacity(requirements.len());
		for requirement in &requirements {
			let needs = requirement.memory_requirements;
			let kind = self
				.device
				.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)
				.or_else(|| {
					self.device
						.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::empty())
				})
				.ok_or_else(|| unsupported("no memory for a video session"))?;
			let info = vk::MemoryAllocateInfo::default()
				.allocation_size(needs.size)
				.memory_type_index(kind);
			// SAFETY: the driver named the size and type.
			let memory = check("allocate session memory", unsafe { api.allocate_memory(&info, None) })?;
			self.memory.push(memory);
			bindings.push(
				vk::BindVideoSessionMemoryInfoKHR::default()
					.memory_bind_index(requirement.memory_bind_index)
					.memory(memory)
					.memory_size(needs.size),
			);
		}
		if bindings.is_empty() {
			return Ok(());
		}
		// SAFETY: each binding has an allocation of its own that satisfies it.
		vk_check("bind session memory", unsafe {
			(fp.bind_video_session_memory_khr)(api.handle(), self.raw, bindings.len() as u32, bindings.as_ptr())
		})
	}
}

impl Drop for VideoSession {
	fn drop(&mut self) {
		self.destroy_parameters();
		let api = &self.device.raw;
		let fp = self.device.video_queue.fp();
		// SAFETY: the owner drained the work using the session, or its setup failed.
		unsafe {
			(fp.destroy_video_session_khr)(api.handle(), self.raw, std::ptr::null());
			for memory in self.memory.drain(..) {
				api.free_memory(memory, None);
			}
		}
	}
}

/// The commands of one picture, and what they use.
pub(crate) struct Encode<'a> {
	pub(crate) session: &'a Session,
	pub(crate) command: vk::CommandBuffer,
	pub(crate) input: &'a Image,
	pub(crate) output: &'a Buffer,
	pub(crate) query: vk::QueryPool,
	/// The rate control the last picture left, or `None` for the session's first.
	pub(crate) applied: Option<api::Rate>,
	pub(crate) desired: api::Rate,
}

impl Encode<'_> {
	/// Records `picture` of `stream`.
	///
	/// # Safety
	///
	/// The command is recording, `applied` is what the previously submitted picture left, and
	/// `picture`'s reference is in the DPB by the time this runs.
	pub(crate) unsafe fn record(self, picture: &Planned) {
		let (current, reference) = (picture.current(), picture.reference());
		match picture {
			Planned::H264(step) => {
				let info = codec::h264_reference(step.current_ref);
				let mut setup = vk::VideoEncodeH264DpbSlotInfoKHR::default().std_reference_info(&info);
				let info = step.ref_info.map(codec::h264_reference);
				let mut old = info
					.as_ref()
					.map(|info| vk::VideoEncodeH264DpbSlotInfoKHR::default().std_reference_info(info));
				let lists = step.lists.map(codec::h264_lists);
				let (mut info, slice) = codec::h264_picture(step.picture, step.slice);
				info.pRefLists = lists.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
				let slice = vk::VideoEncodeH264NaluSliceInfoKHR::default().std_slice_header(&slice);
				let mut codec = vk::VideoEncodeH264PictureInfoKHR::default()
					.std_picture_info(&info)
					.nalu_slice_entries(std::slice::from_ref(&slice));
				// SAFETY: the caller's.
				unsafe { self.commands(current, reference, &mut setup, old.as_mut(), &mut codec) };
			}
			Planned::H265(step) => {
				let info = codec::h265_reference(step.current_ref);
				let mut setup = vk::VideoEncodeH265DpbSlotInfoKHR::default().std_reference_info(&info);
				let info = step.ref_info.map(codec::h265_reference);
				let mut old = info
					.as_ref()
					.map(|info| vk::VideoEncodeH265DpbSlotInfoKHR::default().std_reference_info(info));
				let lists = step.lists.map(codec::h265_lists);
				let rps = codec::h265_rps(step.rps);
				let (mut info, slice) = codec::h265_picture(step.picture, step.slice);
				if let Some(lists) = &lists {
					info.pRefLists = lists;
					info.pShortTermRefPicSet = &rps;
				}
				let slice = vk::VideoEncodeH265NaluSliceSegmentInfoKHR::default().std_slice_segment_header(&slice);
				let mut codec = vk::VideoEncodeH265PictureInfoKHR::default()
					.std_picture_info(&info)
					.nalu_slice_segment_entries(std::slice::from_ref(&slice));
				// SAFETY: the caller's.
				unsafe { self.commands(current, reference, &mut setup, old.as_mut(), &mut codec) };
			}
		}
	}

	unsafe fn commands<Slot, Picture>(
		self,
		current: Coded,
		reference: Option<Coded>,
		setup: &mut Slot,
		old: Option<&mut Slot>,
		codec: &mut Picture,
	) where
		Slot: vk::ExtendsVideoReferenceSlotInfoKHR,
		Picture: vk::ExtendsVideoEncodeInfoKHR,
	{
		let session = self.session;
		let device = &session.device;
		let api = &device.raw;
		let fp = device.video_queue.fp();
		let command = self.command;
		let dpb = session.dpb.as_ref().expect("an open session has its DPB");
		let resource = |view, layer: u8| {
			vk::VideoPictureResourceInfoKHR::default()
				.coded_extent(session.coded)
				.image_view_binding(view)
				.base_array_layer(layer.into())
		};
		let destination = resource(dpb.view, current.slot);
		let setup = vk::VideoReferenceSlotInfoKHR::default()
			.slot_index(current.slot.into())
			.picture_resource(&destination)
			.push_next(setup);
		let old_resource = reference.map(|it| resource(dpb.view, it.slot));
		let old = reference
			.zip(old_resource.as_ref())
			.zip(old)
			.map(|((it, resource), info)| {
				vk::VideoReferenceSlotInfoKHR::default()
					.slot_index(it.slot.into())
					.picture_resource(resource)
					.push_next(info)
			});
		// A negative index binds the layer this picture is written to. Encoding it is what
		// associates the layer with its slot.
		let mut slots = vec![
			vk::VideoReferenceSlotInfoKHR::default()
				.slot_index(-1)
				.picture_resource(&destination),
		];
		slots.extend(old);
		let begin = vk::VideoBeginCodingInfoKHR::default()
			.video_session(session.raw)
			.video_session_parameters(session.parameters)
			.reference_slots(&slots);
		let barrier = image_barrier(dpb.raw)
			.subresource_range(vk::ImageSubresourceRange {
				layer_count: DPB_SLOTS,
				..RANGE
			})
			.old_layout(if self.applied.is_some() {
				vk::ImageLayout::VIDEO_ENCODE_DPB_KHR
			} else {
				vk::ImageLayout::UNDEFINED
			})
			.new_layout(vk::ImageLayout::VIDEO_ENCODE_DPB_KHR)
			.src_stage_mask(vk::PipelineStageFlags2::VIDEO_ENCODE_KHR)
			.src_access_mask(vk::AccessFlags2::VIDEO_ENCODE_WRITE_KHR)
			.dst_stage_mask(vk::PipelineStageFlags2::VIDEO_ENCODE_KHR)
			.dst_access_mask(vk::AccessFlags2::VIDEO_ENCODE_READ_KHR | vk::AccessFlags2::VIDEO_ENCODE_WRITE_KHR);
		let encode = vk::VideoEncodeInfoKHR::default()
			.dst_buffer(self.output.raw)
			.dst_buffer_range(self.output.size)
			.src_picture_resource(resource(self.input.view, 0))
			.setup_reference_slot(&setup)
			.reference_slots(old.as_slice())
			.push_next(codec);
		let to_host = vk::MemoryBarrier2::default()
			.src_stage_mask(vk::PipelineStageFlags2::VIDEO_ENCODE_KHR)
			.src_access_mask(vk::AccessFlags2::VIDEO_ENCODE_WRITE_KHR)
			.dst_stage_mask(vk::PipelineStageFlags2::HOST)
			.dst_access_mask(vk::AccessFlags2::HOST_READ);
		// SAFETY: the caller is recording the command, and every structure lives through the call
		// taking it. The images, buffer, and query were made for this session's profile.
		unsafe {
			api.cmd_reset_query_pool(command, self.query, 0, 1);
			api.cmd_pipeline_barrier2(
				command,
				&vk::DependencyInfo::default().image_memory_barriers(&[barrier]),
			);
			if let Some(applied) = self.applied {
				codec::rate_control(applied, session.codec, |rate| {
					(fp.cmd_begin_video_coding_khr)(command, &begin.push_next(rate));
				});
			} else {
				(fp.cmd_begin_video_coding_khr)(command, &begin);
				(fp.cmd_control_video_coding_khr)(
					command,
					&vk::VideoCodingControlInfoKHR::default().flags(vk::VideoCodingControlFlagsKHR::RESET),
				);
			}
			if self.applied != Some(self.desired) {
				codec::rate_control(self.desired, session.codec, |rate| {
					let control = vk::VideoCodingControlInfoKHR::default()
						.flags(vk::VideoCodingControlFlagsKHR::ENCODE_RATE_CONTROL)
						.push_next(rate);
					(fp.cmd_control_video_coding_khr)(command, &control);
				});
			}
			api.cmd_begin_query(command, self.query, 0, vk::QueryControlFlags::empty());
			(device.encode_queue.fp().cmd_encode_video_khr)(command, &encode);
			api.cmd_end_query(command, self.query, 0);
			(fp.cmd_end_video_coding_khr)(command, &vk::VideoEndCodingInfoKHR::default());
			api.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().memory_barriers(&[to_host]));
		}
	}
}
