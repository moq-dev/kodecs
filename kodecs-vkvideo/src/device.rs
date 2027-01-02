use crate::{Codec, DeviceSelect, Error, api, check, unsupported, vk_error};
use ash::vk;
use std::ffi::CStr;
use std::sync::{Arc, Mutex, PoisonError};

/// A Vulkan device shared by the encoders and decoders opened on it.
#[derive(Clone)]
pub struct Device(pub(crate) Arc<Inner>);

pub(crate) struct Inner {
	pub(crate) instance: Instance,
	pub(crate) physical: vk::PhysicalDevice,
	pub(crate) raw: ash::Device,
	/// Copies and converts frames.
	pub(crate) compute: Arc<Queue>,
	pub(crate) video: Arc<Queue>,
	pub(crate) decode: Arc<Queue>,
	pub(crate) decode_queue: ash::khr::video_decode_queue::Device,
	pub(crate) decode_status: bool,
	decode_codecs: Vec<Codec>,
	pub(crate) video_queue: ash::khr::video_queue::Device,
	pub(crate) encode_queue: ash::khr::video_encode_queue::Device,
	#[cfg(unix)]
	pub(crate) max_storage_buffer_range: u32,
	pub(crate) max_memory_allocation_count: u32,
	memory: vk::PhysicalDeviceMemoryProperties,
	codecs: Vec<Codec>,
	pub(crate) name: String,
	device_uuid: [u8; 16],
	driver_uuid: [u8; 16],
	#[cfg(unix)]
	pub(crate) external: External,
}

/// The optional extensions that importing images needs, where the driver has them.
#[cfg(unix)]
pub(crate) struct External {
	/// `VK_KHR_external_memory_fd`.
	pub(crate) memory: Option<ash::khr::external_memory_fd::Device>,
	/// `VK_KHR_external_semaphore_fd`.
	pub(crate) semaphore: Option<ash::khr::external_semaphore_fd::Device>,
	/// All of [`DMA_BUF`].
	pub(crate) dma_buf: bool,
}

#[cfg(unix)]
const DMA_BUF: [&CStr; 3] = [
	ash::ext::external_memory_dma_buf::NAME,
	ash::ext::image_drm_format_modifier::NAME,
	ash::ext::queue_family_foreign::NAME,
];

/// A loaded Vulkan instance, destroyed as it drops.
pub(crate) struct Instance {
	pub(crate) raw: ash::Instance,
	/// Keeps the library loaded.
	pub(crate) entry: ash::Entry,
}

impl Instance {
	fn open(entry: ash::Entry) -> Result<Self, Error> {
		let app = vk::ApplicationInfo::default()
			.application_name(c"kodecs-vkvideo")
			.api_version(vk::API_VERSION_1_3);
		// SAFETY: the create info borrows only the live application info.
		let raw = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) };
		let raw = raw.map_err(|error| match error {
			// How a loader without a driver answers.
			vk::Result::ERROR_INCOMPATIBLE_DRIVER => unsupported("no Vulkan driver is installed"),
			error => vk_error("create an instance", error),
		})?;
		Ok(Self { raw, entry })
	}
}

impl Drop for Instance {
	fn drop(&mut self) {
		// SAFETY: the device made from this instance is destroyed first.
		unsafe { self.raw.destroy_instance(None) };
	}
}

pub(crate) const fn operation(codec: Codec) -> vk::VideoCodecOperationFlagsKHR {
	match codec {
		Codec::H264 => vk::VideoCodecOperationFlagsKHR::ENCODE_H264,
		Codec::H265 => vk::VideoCodecOperationFlagsKHR::ENCODE_H265,
	}
}

const fn extension(codec: Codec) -> &'static CStr {
	match codec {
		Codec::H264 => ash::khr::video_encode_h264::NAME,
		Codec::H265 => ash::khr::video_encode_h265::NAME,
	}
}

pub(crate) const fn decode_operation(codec: Codec) -> vk::VideoCodecOperationFlagsKHR {
	match codec {
		Codec::H264 => vk::VideoCodecOperationFlagsKHR::DECODE_H264,
		Codec::H265 => vk::VideoCodecOperationFlagsKHR::DECODE_H265,
	}
}

/// A physical device that supports the requested operations.
struct Candidate {
	name: String,
	extensions: Vec<&'static CStr>,
	compute: u32,
	video: u32,
	decode: u32,
	decode_status: bool,
	#[cfg(unix)]
	max_storage_buffer_range: u32,
	max_memory_allocation_count: u32,
	device_uuid: [u8; 16],
	driver_uuid: [u8; 16],
}

impl Device {
	/// Loads Vulkan and opens the first device `select` names that encodes all of `codecs`.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] if `codecs` is empty, if there is no Vulkan loader, or if no such
	/// device has a Vulkan 1.3 driver with a video encode queue for them. H.265 also requires a
	/// [verified transform hierarchy](Codec::H265). It says why each device was passed over.
	pub fn open(select: &DeviceSelect, codecs: &[Codec]) -> Result<Self, Error> {
		Self::open_for(select, codecs, &[])
	}

	/// Opens the first matching device supporting all requested operations. Pass an empty
	/// slice for either direction to avoid requiring its extensions or queue.
	///
	/// # Errors
	///
	/// [`Error::Unsupported`] for an empty request or when no GPU meets it. Decode probes
	/// progressive Main 8-bit 4:2:0 and NV12 readback. The stream's profile, dimensions and
	/// reference requirements are checked again when its first picture arrives.
	pub fn open_for(select: &DeviceSelect, codecs: &[Codec], decode: &[Codec]) -> Result<Self, Error> {
		if codecs.is_empty() && decode.is_empty() {
			return Err(unsupported("name at least one codec to encode or decode"));
		}
		// SAFETY: loading the system's Vulkan loader runs only its own initializers, and the entry
		// outlives every object whose functions come from it.
		let entry =
			unsafe { ash::Entry::load() }.map_err(|e| unsupported(format!("the Vulkan loader is unavailable: {e}")))?;
		Self::with_entry(entry, select, codecs, decode)
	}

	/// Opens a device as [`open`](Self::open) does, through an entry already loaded.
	pub(crate) fn with_entry(
		entry: ash::Entry,
		select: &DeviceSelect,
		codecs: &[Codec],
		decode: &[Codec],
	) -> Result<Self, Error> {
		let instance = Instance::open(entry)?;
		#[cfg(target_os = "linux")]
		let render_node = match select {
			DeviceSelect::RenderNode(path) => Some(render_node(path)?),
			_ => None,
		};
		#[cfg(not(target_os = "linux"))]
		let render_node = None;
		// SAFETY: the instance is live.
		let devices = check("enumerate physical devices", unsafe {
			instance.raw.enumerate_physical_devices()
		})?;
		let mut refused = Vec::new();
		for physical in devices {
			match Candidate::probe(&instance, physical, select, render_node, codecs, decode)? {
				Ok(candidate) => {
					tracing::debug!(device = candidate.name, "opening Vulkan Video device");
					return Inner::create(instance, physical, candidate, codecs, decode)
						.map(|inner| Self(Arc::new(inner)));
				}
				Err(reason) => refused.push(reason),
			}
		}
		if refused.is_empty() {
			refused.push("there are no Vulkan devices".into());
		}
		Err(unsupported(format!(
			"no Vulkan device for encode {codecs:?}, decode {decode:?}: {}",
			refused.join("; ")
		)))
	}

	/// The driver's name for the device.
	pub fn name(&self) -> &str {
		&self.0.name
	}

	/// The Vulkan device UUID.
	pub fn device_uuid(&self) -> [u8; 16] {
		self.0.device_uuid
	}

	/// The Vulkan driver UUID.
	pub fn driver_uuid(&self) -> [u8; 16] {
		self.0.driver_uuid
	}

	/// Whether it was opened to decode `codec`.
	pub fn decodes(&self, codec: Codec) -> bool {
		self.0.decode_codecs.contains(&codec)
	}

	/// Whether it was opened to encode `codec`.
	pub fn encodes(&self, codec: Codec) -> bool {
		self.0.codecs.contains(&codec)
	}
}

impl std::fmt::Debug for Device {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Device")
			.field("name", &self.0.name)
			.field("encode", &self.0.codecs)
			.field("decode", &self.0.decode_codecs)
			.finish_non_exhaustive()
	}
}

/// The major and minor numbers of a render node.
#[cfg(target_os = "linux")]
fn render_node(path: &std::path::Path) -> Result<(i64, i64), Error> {
	use std::os::unix::fs::{FileTypeExt, MetadataExt};
	let node = std::fs::metadata(path).map_err(|e| unsupported(format!("{}: {e}", path.display())))?;
	if !node.file_type().is_char_device() {
		return Err(unsupported(format!("{} is not a DRM render node", path.display())));
	}
	Ok(split_dev(node.rdev()))
}

/// Splits a Linux `dev_t`, as `gnu_dev_major` and `gnu_dev_minor` do.
#[cfg(target_os = "linux")]
pub(crate) fn split_dev(dev: u64) -> (i64, i64) {
	api::split_dev(dev)
}

impl Candidate {
	/// The inner error says why this device cannot be used, and the outer one that Vulkan failed.
	fn probe(
		instance: &Instance,
		physical: vk::PhysicalDevice,
		select: &DeviceSelect,
		render_node: Option<(i64, i64)>,
		codecs: &[Codec],
		decode_codecs: &[Codec],
	) -> Result<Result<Self, String>, Error> {
		let api = &instance.raw;
		let mut id = vk::PhysicalDeviceIDProperties::default();
		let mut driver = vk::PhysicalDeviceDriverProperties::default();
		let mut properties = vk::PhysicalDeviceProperties2::default()
			.push_next(&mut id)
			.push_next(&mut driver);
		// SAFETY: the physical device belongs to this instance and the chain is live.
		unsafe { api.get_physical_device_properties2(physical, &mut properties) };
		let properties = properties.properties;
		let name = properties
			.device_name_as_c_str()
			.unwrap_or_default()
			.to_string_lossy()
			.into_owned();
		let refuse = |reason: &str| Ok(Err(format!("{name} {reason}")));
		if let DeviceSelect::Uuid {
			device_uuid,
			driver_uuid,
		} = select && (id.device_uuid != *device_uuid || id.driver_uuid != *driver_uuid)
		{
			return refuse("has other UUIDs");
		}
		// SAFETY: as above.
		let available = check("enumerate device extensions", unsafe {
			api.enumerate_device_extension_properties(physical)
		})?;
		let supports = |name: &CStr| available.iter().any(|e| e.extension_name_as_c_str() == Ok(name));
		if let Some(wanted) = render_node {
			let mut node = vk::PhysicalDeviceDrmPropertiesEXT::default();
			if supports(ash::ext::physical_device_drm::NAME) {
				let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut node);
				// SAFETY: the driver supports the chained structure.
				unsafe { api.get_physical_device_properties2(physical, &mut properties) };
			}
			if node.has_render == vk::FALSE || (node.render_major, node.render_minor) != wanted {
				return refuse("is on another render node");
			}
		}
		if properties.api_version < vk::API_VERSION_1_3 {
			return refuse("lacks Vulkan 1.3");
		}
		// Vulkan does not expose the H.265 transform depths, so only admit hardware verified against
		// the depths in codec::tools, even if another driver advertises the same codec. AMD's firmware
		// picks them and RADV has no way to pass them on, so later Mesa releases code the same ones.
		if codecs.contains(&Codec::H265)
			&& !api::check_h265_verified_driver(
				properties.vendor_id,
				properties.device_id,
				driver.driver_id == vk::DriverId::MESA_RADV,
				properties.driver_version,
			) {
			return refuse("has unverified H.265 transform depths (requires AMD RX 9070 with RADV 26.3.2 or later)");
		}
		let mut extensions = vec![ash::khr::video_queue::NAME];
		if !codecs.is_empty() {
			extensions.push(ash::khr::video_encode_queue::NAME);
		}
		if !decode_codecs.is_empty() {
			extensions.push(ash::khr::video_decode_queue::NAME);
			for codec in decode_codecs {
				let name = match codec {
					Codec::H264 => ash::khr::video_decode_h264::NAME,
					Codec::H265 => ash::khr::video_decode_h265::NAME,
				};
				if !extensions.contains(&name) {
					extensions.push(name);
				}
			}
		}
		for &codec in codecs {
			if !extensions.contains(&extension(codec)) {
				extensions.push(extension(codec));
			}
		}
		if let Some(missing) = extensions.iter().find(|name| !supports(name)) {
			return refuse(&format!("lacks {}", missing.to_string_lossy()));
		}
		#[cfg(unix)]
		{
			let fds = [
				ash::khr::external_memory_fd::NAME,
				ash::khr::external_semaphore_fd::NAME,
			];
			extensions.extend(fds.into_iter().filter(|name| supports(name)));
			if DMA_BUF.iter().all(|name| supports(name)) {
				extensions.extend(DMA_BUF);
			}
		}

		let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default();
		let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default();
		let mut features = vk::PhysicalDeviceFeatures2::default()
			.push_next(&mut vulkan12)
			.push_next(&mut vulkan13);
		// SAFETY: both chained structures are core in the version checked above.
		unsafe { api.get_physical_device_features2(physical, &mut features) };
		if vulkan12.timeline_semaphore == vk::FALSE || vulkan13.synchronization2 == vk::FALSE {
			return refuse("lacks timeline semaphores or synchronization2");
		}

		// SAFETY: the physical device belongs to this instance.
		let count = unsafe { api.get_physical_device_queue_family_properties2_len(physical) };
		let mut video = vec![vk::QueueFamilyVideoPropertiesKHR::default(); count];
		let mut status = vec![vk::QueueFamilyQueryResultStatusPropertiesKHR::default(); count];
		let mut families: Vec<_> = video
			.iter_mut()
			.zip(&mut status)
			.map(|(video, status)| vk::QueueFamilyProperties2::default().push_next(video).push_next(status))
			.collect();
		// SAFETY: there is an entry for each family, whose chains the video extensions define.
		unsafe { api.get_physical_device_queue_family_properties2(physical, &mut families) };
		let flags: Vec<_> = families.iter().map(|f| f.queue_family_properties.queue_flags).collect();
		drop(families);
		let Some(compute) = flags.iter().position(|flags| flags.contains(vk::QueueFlags::COMPUTE)) else {
			return refuse("has no compute queue");
		};
		let wanted = codecs
			.iter()
			.fold(vk::VideoCodecOperationFlagsKHR::NONE, |all, &codec| {
				all | operation(codec)
			});
		let encode = if codecs.is_empty() {
			compute
		} else if let Some(index) = (0..count).find(|&i| {
			flags[i].contains(vk::QueueFlags::VIDEO_ENCODE_KHR)
				&& video[i].video_codec_operations.contains(wanted)
				// RADV reports a flag bit rather than `TRUE`.
				&& status[i].query_result_status_support != vk::FALSE
		}) {
			index
		} else {
			return refuse("has no encode queue that reports status for every codec");
		};
		let operations = decode_codecs
			.iter()
			.fold(vk::VideoCodecOperationFlagsKHR::NONE, |ops, &codec| {
				ops | decode_operation(codec)
			});
		let decode = if decode_codecs.is_empty() {
			compute
		} else if let Some(index) = (0..count).find(|&i| {
			flags[i].contains(vk::QueueFlags::VIDEO_DECODE_KHR) && video[i].video_codec_operations.contains(operations)
		}) {
			index
		} else {
			return refuse(&format!("has no decode queue for {decode_codecs:?}"));
		};
		for &codec in decode_codecs {
			match crate::decode::probe(instance, physical, codec) {
				Ok(()) => {}
				Err(Error::Unsupported(reason)) => return refuse(&format!("cannot decode {codec:?}: {reason}")),
				Err(error) => return Err(error),
			}
		}
		Ok(Ok(Self {
			decode: decode as u32,
			decode_status: status[decode].query_result_status_support != vk::FALSE,
			name,
			extensions,
			compute: compute as u32,
			video: encode as u32,
			#[cfg(unix)]
			max_storage_buffer_range: properties.limits.max_storage_buffer_range,
			max_memory_allocation_count: properties.limits.max_memory_allocation_count,
			device_uuid: id.device_uuid,
			driver_uuid: id.driver_uuid,
		}))
	}
}

impl Inner {
	fn create(
		instance: Instance,
		physical: vk::PhysicalDevice,
		candidate: Candidate,
		codecs: &[Codec],
		decode_codecs: &[Codec],
	) -> Result<Self, Error> {
		let api = &instance.raw;
		let queue = |family| {
			vk::DeviceQueueCreateInfo::default()
				.queue_family_index(family)
				.queue_priorities(&[1.0])
		};
		let mut queues = vec![queue(candidate.compute)];
		if candidate.video != candidate.compute {
			queues.push(queue(candidate.video));
		}
		if candidate.decode != candidate.compute && candidate.decode != candidate.video {
			queues.push(queue(candidate.decode));
		}
		let names: Vec<_> = candidate.extensions.iter().map(|name| name.as_ptr()).collect();
		let mut vulkan12 = vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true);
		let mut vulkan13 = vk::PhysicalDeviceVulkan13Features::default().synchronization2(true);
		let info = vk::DeviceCreateInfo::default()
			.queue_create_infos(&queues)
			.enabled_extension_names(&names)
			.push_next(&mut vulkan12)
			.push_next(&mut vulkan13);
		// SAFETY: the probe found these extensions, features, and queue families on this device.
		let raw = check("create a device", unsafe { api.create_device(physical, &info, None) })?;
		let queue = |family| {
			Arc::new(Queue {
				family,
				// SAFETY: one queue of this family was created above.
				raw: unsafe { raw.get_device_queue(family, 0) },
				lock: Mutex::default(),
			})
		};
		let compute = queue(candidate.compute);
		let video = if candidate.video == candidate.compute {
			compute.clone()
		} else {
			queue(candidate.video)
		};
		#[cfg(unix)]
		let external = {
			let enabled = |name: &CStr| candidate.extensions.contains(&name);
			External {
				memory: enabled(ash::khr::external_memory_fd::NAME)
					.then(|| ash::khr::external_memory_fd::Device::new(api, &raw)),
				semaphore: enabled(ash::khr::external_semaphore_fd::NAME)
					.then(|| ash::khr::external_semaphore_fd::Device::new(api, &raw)),
				dma_buf: DMA_BUF.iter().all(|name| enabled(name)),
			}
		};
		Ok(Self {
			decode: if candidate.decode == candidate.compute {
				compute.clone()
			} else if candidate.decode == candidate.video {
				video.clone()
			} else {
				queue(candidate.decode)
			},
			decode_queue: ash::khr::video_decode_queue::Device::new(api, &raw),
			decode_codecs: decode_codecs.to_vec(),
			decode_status: candidate.decode_status,
			video_queue: ash::khr::video_queue::Device::new(api, &raw),
			encode_queue: ash::khr::video_encode_queue::Device::new(api, &raw),
			// SAFETY: the physical device belongs to this instance.
			memory: unsafe { api.get_physical_device_memory_properties(physical) },
			#[cfg(unix)]
			max_storage_buffer_range: candidate.max_storage_buffer_range,
			max_memory_allocation_count: candidate.max_memory_allocation_count,
			codecs: codecs.to_vec(),
			name: candidate.name,
			device_uuid: candidate.device_uuid,
			driver_uuid: candidate.driver_uuid,
			#[cfg(unix)]
			external,
			physical,
			compute,
			video,
			raw,
			instance,
		})
	}

	/// The first memory type among `bits` with `flags`.
	pub(crate) fn memory_type(&self, bits: u32, flags: vk::MemoryPropertyFlags) -> Option<u32> {
		(0..self.memory.memory_type_count).find(|&index| {
			bits & (1 << index) != 0 && self.memory.memory_types[index as usize].property_flags.contains(flags)
		})
	}

	/// Size of the largest heap backing any memory type with all `flags`, or `0` when unreported.
	pub(crate) fn max_heap_bytes(&self, flags: vk::MemoryPropertyFlags) -> u64 {
		let type_count = (self.memory.memory_type_count as usize).min(self.memory.memory_types.len());
		let heap_count = (self.memory.memory_heap_count as usize).min(self.memory.memory_heaps.len());
		let types = &self.memory.memory_types[..type_count];
		let heaps = &self.memory.memory_heaps[..heap_count];
		types
			.iter()
			.filter(|kind| kind.property_flags.contains(flags))
			.filter_map(|kind| heaps.get(kind.heap_index as usize))
			.map(|heap| heap.size)
			.max()
			.unwrap_or(0)
	}
}

impl Drop for Inner {
	fn drop(&mut self) {
		// SAFETY: every resource holds this device until its work finished and it was destroyed.
		unsafe { self.raw.destroy_device(None) };
	}
}

/// A queue that every encoder on the device shares.
pub(crate) struct Queue {
	pub(crate) family: u32,
	raw: vk::Queue,
	lock: Mutex<()>,
}

impl Queue {
	pub(crate) fn wait_idle(&self, device: &Inner) -> bool {
		let _lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
		// SAFETY: the lock serializes host access to the queue.
		match unsafe { device.raw.queue_wait_idle(self.raw) } {
			// Vulkan's Lost Device rules treat a wait reporting device loss
			// like success for determining whether resources are in use.
			Ok(()) | Err(vk::Result::ERROR_DEVICE_LOST) => true,
			Err(error) => {
				tracing::warn!(%error, "Vulkan queue did not drain");
				false
			}
		}
	}

	/// Submits a command, with its waits and signals ordered at every stage.
	///
	/// # Safety
	///
	/// The command is recorded and not pending, and it, the semaphores, the fence, and all they use
	/// stay alive until it finishes.
	pub(crate) unsafe fn submit(
		&self,
		device: &Inner,
		command: vk::CommandBuffer,
		wait: Option<(vk::Semaphore, u64)>,
		signal: Option<(vk::Semaphore, u64)>,
		fence: vk::Fence,
	) -> Result<(), Error> {
		let semaphore = |(semaphore, value)| {
			vk::SemaphoreSubmitInfo::default()
				.semaphore(semaphore)
				.value(value)
				.stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
		};
		let waits = wait.map(semaphore);
		let signals = signal.map(semaphore);
		let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(command)];
		let info = vk::SubmitInfo2::default()
			.command_buffer_infos(&commands)
			.wait_semaphore_infos(waits.as_slice())
			.signal_semaphore_infos(signals.as_slice());
		let _lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
		// SAFETY: the caller keeps the submission alive, and the lock serializes submissions.
		check("submit work", unsafe {
			device.raw.queue_submit2(self.raw, &[info], fence)
		})
	}
}
