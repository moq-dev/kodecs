//! A scripted Vulkan driver, so the tests run the crate's own Vulkan calls without a GPU and under
//! Miri.
//!
//! It holds the crate to the rules a real driver trusts it with, by panicking (which aborts, across
//! the C ABI) when one is broken: every object is destroyed once, after the work that uses it is
//! known to have finished. It follows every `p_next` chain and Standard Video pointer it is given,
//! so Miri sees a dangling or unwritable one.
//!
//! Work runs as late as Vulkan allows: only once the host waits for it. A read of a bitstream not
//! waited for then finds the uninitialized bytes `vkAllocateMemory` returns.

use crate::{Codec, Device, DeviceSelect, Error};
use ash::vk::{self, Handle, TaggedStructure, native::*};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::mem::MaybeUninit;
use std::os::fd::{FromRawFd, OwnedFd};

#[cfg(test)]
mod test;

const COMPUTE: u32 = 0;
const VIDEO: u32 = 1;
/// The memory every image needs.
const IMAGE_BYTES: u64 = 4096;
/// The only DRM format modifier, which has one plane.
const LINEAR: u64 = 0;
const EXTENSIONS: [&CStr; 12] = [
	ash::khr::video_decode_queue::NAME,
	ash::khr::video_decode_h264::NAME,
	ash::khr::video_decode_h265::NAME,
	ash::khr::video_queue::NAME,
	ash::khr::video_encode_queue::NAME,
	ash::khr::video_encode_h264::NAME,
	ash::khr::video_encode_h265::NAME,
	ash::khr::external_memory_fd::NAME,
	ash::khr::external_semaphore_fd::NAME,
	ash::ext::external_memory_dma_buf::NAME,
	ash::ext::image_drm_format_modifier::NAME,
	ash::ext::queue_family_foreign::NAME,
];
/// Memory types by index. Only the first is not host-visible.
const MEMORY: [vk::MemoryPropertyFlags; 3] = [
	vk::MemoryPropertyFlags::DEVICE_LOCAL,
	vk::MemoryPropertyFlags::from_raw(0b0110),
	vk::MemoryPropertyFlags::from_raw(0b1110),
];

thread_local! {
	/// The driver of this test. Each test calls it from its own thread alone.
	static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn state<T>(with: impl FnOnce(&mut State) -> T) -> T {
	STATE.with_borrow_mut(|state| with(state.as_mut().expect("a test installed the driver")))
}

/// What a finished command did.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Op {
	Barrier {
		image: u64,
		families: (u32, u32),
		layouts: (vk::ImageLayout, vk::ImageLayout),
	},
	Convert,
	Copy {
		buffer: u64,
	},
	Reset,
	/// A new bitrate.
	Rate(u64),
	Decode {
		buffer: u64,
		size: usize,
		query: u64,
		slots: (i32, Vec<i32>),
		offsets: Vec<u32>,
	},
	Download {
		buffer: u64,
		size: usize,
	},
	Encode {
		buffer: u64,
		query: u64,
		idr: bool,
		/// The DPB slot written, and the one read.
		slots: (i32, Option<i32>),
	},
}

#[derive(Default)]
struct Object {
	kind: &'static str,
	/// The pool this goes with.
	parent: u64,
	/// What work using this also uses.
	uses: BTreeSet<u64>,
	data: Data,
}

#[derive(Default)]
enum Data {
	#[default]
	None,
	Memory {
		/// Null unless host-visible.
		bytes: *mut MaybeUninit<u8>,
		size: usize,
		mapped: bool,
		_fd: Option<OwnedFd>,
	},
	Buffer {
		size: usize,
		memory: u64,
	},
	Fence(Fence),
	Semaphore {
		fd: Option<OwnedFd>,
	},
	Command {
		recording: bool,
		ops: Vec<Op>,
	},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fence {
	Unsignalled,
	Pending,
	Signalled,
}

struct Submission {
	queue: u32,
	uses: BTreeSet<u64>,
	ops: Vec<Op>,
	wait: Option<(u64, u64)>,
	signal: Option<(u64, u64)>,
	fence: u64,
	done: bool,
}

struct State {
	/// Fallible calls so far.
	calls: usize,
	/// Fails the call of this number.
	fail_at: Option<usize>,
	/// Fails the named call once, after it succeeded this many times.
	fail: Option<(&'static str, usize)>,
	next: u64,
	objects: BTreeMap<u64, Object>,
	submissions: Vec<Submission>,
	/// What finished, in order.
	log: Vec<Op>,
	/// The bytes each copy from host-visible memory read.
	copied: Vec<Vec<u8>>,
	/// The parameter sets it returns.
	headers: Vec<u8>,
	/// The offset, size, and status of each encode.
	feedback: [u32; 3],
	vendor_id: u32,
	device_id: u32,
	driver_id: vk::DriverId,
	driver_version: u32,
	granularity: vk::Extent2D,
	alignment: u64,
	ctb_sizes: vk::VideoEncodeH265CtbSizeFlagsKHR,
	decode_caps: vk::VideoDecodeCapabilityFlagsKHR,
	decode_status: bool,
	decode_extent: u32,
	decode_queue: bool,
	lost_submission: Option<usize>,
	fail_idle: bool,
	max_memory_allocation_count: u32,
	device_local_heap: u64,
	host_visible_heap: u64,
}

/// The driver, until it is dropped.
pub(crate) struct Mock;

impl Mock {
	pub(crate) fn new(headers: Vec<u8>) -> Self {
		let state = State {
			calls: 0,
			fail_at: None,
			fail: None,
			next: 0x100,
			objects: BTreeMap::new(),
			submissions: Vec::new(),
			log: Vec::new(),
			copied: Vec::new(),
			headers,
			feedback: [3, 5, vk::QueryResultStatusKHR::COMPLETE.as_raw() as u32],
			vendor_id: 0x1002,
			device_id: 0x7550,
			driver_id: vk::DriverId::MESA_RADV,
			driver_version: vk::make_api_version(0, 26, 3, 2),
			granularity: vk::Extent2D { width: 64, height: 16 },
			alignment: 256,
			ctb_sizes: vk::VideoEncodeH265CtbSizeFlagsKHR::TYPE_64,
			decode_caps: vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT,
			decode_status: true,
			decode_extent: 4096,
			decode_queue: true,
			lost_submission: None,
			fail_idle: false,
			max_memory_allocation_count: 4096,
			device_local_heap: 0,
			host_visible_heap: 0,
		};
		assert!(STATE.replace(Some(state)).is_none(), "one driver to a thread");
		Self
	}

	pub(crate) fn decoder(&self, codec: Codec) -> Result<crate::Decoder, Error> {
		// SAFETY: the driver's functions have the types their names promise.
		let entry = unsafe { ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr }) };
		let device = Device::with_entry(entry, &DeviceSelect::Auto, &[], &[codec])?;
		crate::Decoder::new(&device, codec)
	}

	#[cfg(test)]
	pub(crate) fn open(&self, codec: Codec) -> Result<Device, Error> {
		self.open_codecs(&[codec])
	}

	#[cfg(test)]
	fn open_codecs(&self, codecs: &[Codec]) -> Result<Device, Error> {
		// SAFETY: the driver's functions have the types their names promise.
		let entry = unsafe { ash::Entry::from_static_fn(ash::StaticFn { get_instance_proc_addr }) };
		Device::with_entry(entry, &DeviceSelect::Auto, codecs, &[])
	}
}

impl Drop for Mock {
	fn drop(&mut self) {
		let state = STATE.take().expect("the driver is installed");
		if !std::thread::panicking() {
			let live: Vec<_> = state.objects.values().map(|object| object.kind).collect();
			assert!(live.is_empty(), "never destroyed: {live:?}");
		}
	}
}

impl State {
	fn call(&mut self, name: &'static str) -> Result<(), vk::Result> {
		let call = self.calls;
		self.calls += 1;
		let named = match &mut self.fail {
			Some((wanted, 0)) if *wanted == name => {
				self.fail = None;
				true
			}
			Some((wanted, after)) if *wanted == name => {
				*after -= 1;
				false
			}
			_ => false,
		};
		if named || self.fail_at == Some(call) {
			return Err(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY);
		}
		Ok(())
	}

	fn create(&mut self, kind: &'static str, uses: &[u64], data: Data) -> u64 {
		let raw = self.next;
		self.next += 1;
		for used in uses {
			self.object(*used);
		}
		let object = Object {
			kind,
			parent: 0,
			uses: uses.iter().copied().collect(),
			data,
		};
		self.objects.insert(raw, object);
		raw
	}

	fn object(&mut self, raw: u64) -> &mut Object {
		self.objects.get_mut(&raw).expect("a live handle")
	}

	/// Asserts that no work which may still be running uses an object.
	fn assert_idle(&self, raw: u64) {
		let busy = self.submissions.iter().any(|it| !it.done && it.uses.contains(&raw));
		assert!(!busy, "pending work uses this {}", self.objects[&raw].kind);
		assert!(
			!matches!(self.objects[&raw].data, Data::Fence(Fence::Pending)),
			"pending fence signal"
		);
	}

	fn destroy(&mut self, raw: u64, kind: &'static str) {
		if raw == 0 {
			assert_ne!(kind, "VideoSessionParametersKHR", "null destroy crashes RADV 26.3.2");
			return;
		}
		assert_eq!(self.object(raw).kind, kind);
		self.assert_idle(raw);
		let children: Vec<_> = self
			.objects
			.iter()
			.filter(|(_, object)| object.parent == raw)
			.map(|(child, object)| (*child, object.kind))
			.collect();
		for (child, kind) in children {
			self.destroy(child, kind);
		}
		if let Some(Object {
			data: Data::Memory {
				bytes, size, mapped, ..
			},
			..
		}) = self.objects.remove(&raw)
		{
			assert!(!mapped, "the memory is mapped");
			if !bytes.is_null() {
				// SAFETY: `allocate_memory` made it of a box of this size.
				drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(bytes, size)) });
			}
		}
	}

	/// The host-visible bytes behind a buffer.
	fn bytes(&mut self, buffer: u64) -> Option<(*mut MaybeUninit<u8>, usize)> {
		let Data::Buffer { size, memory } = self.object(buffer).data else {
			panic!("not a buffer")
		};
		let Data::Memory { bytes, mapped, .. } = self.object(memory).data else {
			panic!("the buffer has no memory")
		};
		assert!(!mapped, "the host is using the buffer");
		(!bytes.is_null()).then_some((bytes, size))
	}

	/// Adds to a recording command.
	fn record(&mut self, command: vk::CommandBuffer, op: Option<Op>, uses: &[u64]) {
		for used in uses {
			self.object(*used);
		}
		let object = self.object(command.as_raw());
		object.uses.extend(uses);
		let Data::Command { recording: true, ops } = &mut object.data else {
			panic!("the command is not recording")
		};
		ops.extend(op);
	}

	/// Everything an object uses, itself included.
	fn closure(&self, raw: u64, all: &mut BTreeSet<u64>) {
		if all.insert(raw) {
			for used in &self.objects.get(&raw).expect("a live handle").uses {
				self.closure(*used, all);
			}
		}
	}

	/// Finishes only what must have run for a submission to have.
	fn finish(&mut self, last: usize, fences: bool) {
		let queue = self.submissions[last].queue;
		for index in 0..=last {
			if self.submissions[index].queue != queue {
				continue;
			}
			if !self.submissions[index].done {
				// An imported timeline's producer signals what the crate waits for.
				if let Some(wait) = self.submissions[index].wait
					&& !matches!(self.object(wait.0).data, Data::Semaphore { fd: Some(_) })
				{
					let other = self.signaller(wait).expect("nothing signals the semaphore");
					self.finish(other, false);
				}
				for op in self.submissions[index].ops.clone() {
					self.run(&op);
					self.log.push(op);
				}
				self.submissions[index].done = true;
			}
			// A timeline wait can finish all commands while the submission's
			// subsequent fence signal is still pending.
			if fences {
				let fence = std::mem::take(&mut self.submissions[index].fence);
				if fence != 0 {
					self.object(fence).data = Data::Fence(Fence::Signalled);
				}
			}
		}
	}

	fn signaller(&self, (semaphore, value): (u64, u64)) -> Option<usize> {
		self.submissions.iter().position(|it| {
			it.signal
				.is_some_and(|(raw, signal)| raw == semaphore && signal >= value)
		})
	}

	fn run(&mut self, op: &Op) {
		match op {
			Op::Copy { buffer } => {
				if let Some((bytes, size)) = self.bytes(*buffer) {
					// SAFETY: the memory is live, and the crate wrote all of it, as Miri checks.
					let read = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), size) };
					self.copied.push(read.to_vec());
				}
			}
			Op::Decode {
				buffer, size, offsets, ..
			} => {
				let (bytes, available) = self.bytes(*buffer).expect("a host-visible bitstream");
				assert!(*size <= available);
				// SAFETY: the upload initialized the entire submitted range, including its padding.
				let data = unsafe { std::slice::from_raw_parts(bytes.cast::<u8>(), *size) };
				assert_eq!(offsets.first(), Some(&0));
				for &offset in offsets {
					assert!(data[offset as usize..].starts_with(&[0, 0, 1]));
				}
			}
			Op::Download { buffer, size } => {
				let (bytes, available) = self.bytes(*buffer).expect("a host-visible readback");
				assert_eq!(*size, available);
				// SAFETY: both planes cover the whole live allocation.
				unsafe {
					bytes.write_bytes(0x7b, available);
				}
			}
			Op::Encode { buffer, .. } => {
				let (bytes, size) = self.bytes(*buffer).expect("a host-visible bitstream");
				let [offset, written, _] = self.feedback.map(|it| it as usize);
				for (index, byte) in (offset..size).zip(0..written) {
					// SAFETY: the index is within the live memory.
					unsafe { bytes.add(index).write(MaybeUninit::new((byte as u8).wrapping_add(1))) };
				}
			}
			_ => {}
		}
	}
}

/// Runs a fallible call, unless the test has it fail.
fn call(name: &'static str, with: impl FnOnce(&mut State)) -> vk::Result {
	state(|state| match state.call(name) {
		Ok(()) => {
			with(state);
			vk::Result::SUCCESS
		}
		Err(error) => error,
	})
}

/// Every structure of a chain, each read to find the next.
///
/// # Safety
///
/// The chain is of live Vulkan structures.
unsafe fn chain(head: *const c_void) -> Vec<*const vk::BaseInStructure<'static>> {
	let mut all = Vec::new();
	let mut next = head.cast::<vk::BaseInStructure<'_>>();
	while !next.is_null() {
		all.push(next);
		// SAFETY: every Vulkan structure in a chain starts with these fields.
		next = unsafe { (*next).p_next };
	}
	all
}

/// The structure of type `T` in a chain, or null.
///
/// # Safety
///
/// As [`chain`].
unsafe fn find<T: TaggedStructure>(head: *const c_void) -> *const T {
	// SAFETY: the caller's.
	let found = unsafe { chain(head) }
		.into_iter()
		// SAFETY: `chain` read each of these.
		.find(|it| unsafe { (**it).s_type } == T::STRUCTURE_TYPE);
	found.map_or(std::ptr::null(), <*const _>::cast)
}

/// Asserts that a chain names a complete encode profile.
///
/// # Safety
///
/// As [`chain`].
unsafe fn assert_profile(head: *const c_void) {
	// SAFETY: the caller's, and the profile's own chain and codec structure are as live.
	unsafe {
		let profile = find::<vk::VideoProfileInfoKHR<'_>>(head).as_ref().expect("a profile");
		assert_eq!(profile.chroma_subsampling, vk::VideoChromaSubsamplingFlagsKHR::TYPE_420);
		if profile.video_codec_operation == vk::VideoCodecOperationFlagsKHR::DECODE_H264 {
			let codec = &*find::<vk::VideoDecodeH264ProfileInfoKHR<'_>>(profile.p_next);
			assert!(matches!(codec.std_profile_idc, 66 | 77 | 100));
			return;
		}
		if profile.video_codec_operation == vk::VideoCodecOperationFlagsKHR::DECODE_H265 {
			let codec = &*find::<vk::VideoDecodeH265ProfileInfoKHR<'_>>(profile.p_next);
			assert_eq!(codec.std_profile_idc, crate::codec::H265_PROFILE);
			return;
		}
		let usage = find::<vk::VideoEncodeUsageInfoKHR<'_>>(profile.p_next);
		assert_eq!((*usage).tuning_mode, vk::VideoEncodeTuningModeKHR::LOW_LATENCY);
		if profile.video_codec_operation == vk::VideoCodecOperationFlagsKHR::ENCODE_H264 {
			let codec = find::<vk::VideoEncodeH264ProfileInfoKHR<'_>>(profile.p_next);
			assert_eq!((*codec).std_profile_idc, crate::codec::H264_PROFILE);
		} else {
			let codec = find::<vk::VideoEncodeH265ProfileInfoKHR<'_>>(profile.p_next);
			assert_eq!((*codec).std_profile_idc, crate::codec::H265_PROFILE);
		}
	}
}

/// Asserts that a resource made for a video session names its profile.
///
/// # Safety
///
/// As [`chain`].
unsafe fn assert_profiles(head: *const c_void) {
	// SAFETY: the caller's, and the list points to live profiles.
	unsafe {
		let list = find::<vk::VideoProfileListInfoKHR<'_>>(head)
			.as_ref()
			.expect("a profile list");
		assert_eq!(list.profile_count, 1);
		assert_profile(list.p_profiles.cast());
	}
}

/// Answers a query that first sizes its array and then fills it.
///
/// # Safety
///
/// `count` is live, and `out` is null or has `count` entries.
unsafe fn list<T: Copy>(values: &[T], count: *mut u32, out: *mut T) -> vk::Result {
	// SAFETY: the caller's.
	unsafe {
		if !out.is_null() {
			assert_eq!(count.read() as usize, values.len());
			out.copy_from_nonoverlapping(values.as_ptr(), values.len());
		}
		count.write(values.len() as u32);
	}
	vk::Result::SUCCESS
}

/// Objects that only need to be destroyed once idle.
macro_rules! objects {
	($($create:ident($info:ident), $destroy:ident($handle:ident);)*) => { $(
		unsafe extern "system" fn $create(
			_: vk::Device,
			info: *const vk::$info<'_>,
			_: *const vk::AllocationCallbacks<'_>,
			out: *mut vk::$handle,
		) -> vk::Result {
			call(stringify!($create), |state| {
				// SAFETY: the chain and the output are live.
				unsafe {
					chain(info.cast());
					out.write(vk::$handle::from_raw(state.create(stringify!($handle), &[], Data::None)));
				}
			})
		}
		destroys!($destroy($handle));
	)* };
}

macro_rules! destroys {
	($($destroy:ident($handle:ident)),*) => { $(
		unsafe extern "system" fn $destroy(_: vk::Device, raw: vk::$handle, _: *const vk::AllocationCallbacks<'_>) {
			state(|state| state.destroy(raw.as_raw(), stringify!($handle)));
		}
	)* };
}

objects! {
	create_command_pool(CommandPoolCreateInfo), destroy_command_pool(CommandPool);
	create_descriptor_set_layout(DescriptorSetLayoutCreateInfo), destroy_descriptor_set_layout(DescriptorSetLayout);
	create_pipeline_layout(PipelineLayoutCreateInfo), destroy_pipeline_layout(PipelineLayout);
	create_sampler(SamplerCreateInfo), destroy_sampler(Sampler);
	create_shader_module(ShaderModuleCreateInfo), destroy_shader_module(ShaderModule);
	create_descriptor_pool(DescriptorPoolCreateInfo), destroy_descriptor_pool(DescriptorPool);
}
destroys!(
	destroy_fence(Fence),
	destroy_semaphore(Semaphore),
	destroy_query_pool(QueryPool),
	destroy_image(Image),
	destroy_image_view(ImageView),
	destroy_buffer(Buffer),
	free_memory(DeviceMemory),
	destroy_pipeline(Pipeline),
	destroy_video_session(VideoSessionKHR),
	destroy_video_session_parameters(VideoSessionParametersKHR)
);

unsafe extern "system" fn create_instance(
	info: *const vk::InstanceCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Instance,
) -> vk::Result {
	call("create_instance", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			chain(info.cast());
			assert_eq!((*(*info).p_application_info).api_version, vk::API_VERSION_1_3);
			out.write(vk::Instance::from_raw(state.create("Instance", &[], Data::None)));
		}
	})
}

unsafe extern "system" fn destroy_instance(raw: vk::Instance, _: *const vk::AllocationCallbacks<'_>) {
	state(|state| {
		state.destroy(raw.as_raw(), "Instance");
		let live = |kind| state.objects.values().filter(|object| object.kind == kind).count();
		assert!(live("Device") <= live("Instance"), "the instance's device is live");
	});
}

unsafe extern "system" fn enumerate_physical_devices(
	_: vk::Instance,
	count: *mut u32,
	out: *mut vk::PhysicalDevice,
) -> vk::Result {
	match state(|state| state.call("enumerate_physical_devices")) {
		// SAFETY: the arguments are live.
		Ok(()) => unsafe { list(&[vk::PhysicalDevice::from_raw(1)], count, out) },
		Err(error) => error,
	}
}

unsafe extern "system" fn enumerate_device_extension_properties(
	_: vk::PhysicalDevice,
	_: *const c_char,
	count: *mut u32,
	out: *mut vk::ExtensionProperties,
) -> vk::Result {
	let all = EXTENSIONS.map(|name| vk::ExtensionProperties::default().extension_name(name).unwrap());
	match state(|state| state.call("enumerate_device_extension_properties")) {
		// SAFETY: the arguments are live.
		Ok(()) => unsafe { list(&all, count, out) },
		Err(error) => error,
	}
}

unsafe extern "system" fn get_physical_device_properties2(
	_: vk::PhysicalDevice,
	out: *mut vk::PhysicalDeviceProperties2<'_>,
) {
	// SAFETY: the output and its chain are live and writable.
	unsafe {
		chain(out.cast());
		(*out).properties.api_version = vk::API_VERSION_1_3;
		(*out).properties.limits.max_storage_buffer_range = 1 << 27;
		let driver = find::<vk::PhysicalDeviceDriverProperties<'_>>(out.cast()).cast_mut();
		state(|state| {
			(*out).properties.vendor_id = state.vendor_id;
			(*out).properties.device_id = state.device_id;
			(*out).properties.driver_version = state.driver_version;
			(*out).properties.limits.max_memory_allocation_count = state.max_memory_allocation_count;
			(*driver).driver_id = state.driver_id;
		});
		let id = find::<vk::PhysicalDeviceIDProperties<'_>>(out.cast()).cast_mut();
		(*id).device_uuid = [1; 16];
		(*id).driver_uuid = [2; 16];
	}
}

unsafe extern "system" fn get_physical_device_features2(
	_: vk::PhysicalDevice,
	out: *mut vk::PhysicalDeviceFeatures2<'_>,
) {
	// SAFETY: the output and its chain are live and writable.
	unsafe {
		let features = find::<vk::PhysicalDeviceVulkan12Features<'_>>(out.cast()).cast_mut();
		(*features).timeline_semaphore = vk::TRUE;
		let features = find::<vk::PhysicalDeviceVulkan13Features<'_>>(out.cast()).cast_mut();
		(*features).synchronization2 = vk::TRUE;
	}
}

unsafe extern "system" fn get_physical_device_queue_family_properties2(
	_: vk::PhysicalDevice,
	count: *mut u32,
	out: *mut vk::QueueFamilyProperties2<'_>,
) {
	// SAFETY: the count is live, and the output is null or has its entries, whose chains are live.
	unsafe {
		count.write(3);
		if out.is_null() {
			return;
		}
		let decode = out.add(2);
		if state(|s| s.decode_queue) {
			(*decode).queue_family_properties.queue_flags = vk::QueueFlags::VIDEO_DECODE_KHR;
			let video = find::<vk::QueueFamilyVideoPropertiesKHR<'_>>(decode.cast()).cast_mut();
			(*video).video_codec_operations =
				vk::VideoCodecOperationFlagsKHR::DECODE_H264 | vk::VideoCodecOperationFlagsKHR::DECODE_H265;
			let status = find::<vk::QueueFamilyQueryResultStatusPropertiesKHR<'_>>(decode.cast()).cast_mut();
			(*status).query_result_status_support = state(|s| s.decode_status).into();
		}
		let (compute, encode) = (out.add(COMPUTE as usize), out.add(VIDEO as usize));
		(*compute).queue_family_properties.queue_flags = vk::QueueFlags::COMPUTE;
		(*encode).queue_family_properties.queue_flags = vk::QueueFlags::VIDEO_ENCODE_KHR;
		let video = find::<vk::QueueFamilyVideoPropertiesKHR<'_>>(encode.cast()).cast_mut();
		(*video).video_codec_operations =
			vk::VideoCodecOperationFlagsKHR::ENCODE_H264 | vk::VideoCodecOperationFlagsKHR::ENCODE_H265;
		let status = find::<vk::QueueFamilyQueryResultStatusPropertiesKHR<'_>>(encode.cast()).cast_mut();
		(*status).query_result_status_support = vk::TRUE;
	}
}

unsafe extern "system" fn get_physical_device_memory_properties(
	_: vk::PhysicalDevice,
	out: *mut vk::PhysicalDeviceMemoryProperties,
) {
	let (device_local, host_visible) = state(|s| (s.device_local_heap, s.host_visible_heap));
	let mut memory = vk::PhysicalDeviceMemoryProperties {
		memory_type_count: MEMORY.len() as u32,
		memory_heap_count: 2,
		..Default::default()
	};
	memory.memory_heaps[0] = vk::MemoryHeap {
		size: device_local,
		flags: vk::MemoryHeapFlags::DEVICE_LOCAL,
	};
	memory.memory_heaps[1] = vk::MemoryHeap {
		size: host_visible,
		flags: vk::MemoryHeapFlags::empty(),
	};
	for (i, (kind, flags)) in memory.memory_types.iter_mut().zip(MEMORY).enumerate() {
		kind.property_flags = flags;
		kind.heap_index = u32::from(i != 0);
	}
	// SAFETY: the output is live.
	unsafe { out.write(memory) };
}

unsafe extern "system" fn get_physical_device_format_properties2(
	_: vk::PhysicalDevice,
	_: vk::Format,
	out: *mut vk::FormatProperties2<'_>,
) {
	let linear = vk::DrmFormatModifierPropertiesEXT {
		drm_format_modifier: LINEAR,
		drm_format_modifier_plane_count: 1,
		drm_format_modifier_tiling_features: vk::FormatFeatureFlags::SAMPLED_IMAGE
			| vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
	};
	// SAFETY: the output and its chain are live and writable.
	unsafe {
		let modifiers = find::<vk::DrmFormatModifierPropertiesListEXT<'_>>(out.cast()).cast_mut();
		let _ = list(
			&[linear],
			&raw mut (*modifiers).drm_format_modifier_count,
			(*modifiers).p_drm_format_modifier_properties,
		);
	}
}

unsafe extern "system" fn get_physical_device_image_format_properties2(
	_: vk::PhysicalDevice,
	info: *const vk::PhysicalDeviceImageFormatInfo2<'_>,
	out: *mut vk::ImageFormatProperties2<'_>,
) -> vk::Result {
	call("get_physical_device_image_format_properties2", |_| {
		// SAFETY: the input and output chains are live, and the output is writable.
		unsafe {
			chain(info.cast());
			(*out).image_format_properties.max_extent = vk::Extent3D {
				width: 4096,
				height: 4096,
				depth: 1,
			};
			let external = find::<vk::ExternalImageFormatProperties<'_>>(out.cast()).cast_mut();
			(*external).external_memory_properties.external_memory_features =
				vk::ExternalMemoryFeatureFlags::IMPORTABLE;
		}
	})
}

unsafe extern "system" fn get_physical_device_video_capabilities(
	_: vk::PhysicalDevice,
	profile: *const vk::VideoProfileInfoKHR<'_>,
	out: *mut vk::VideoCapabilitiesKHR<'_>,
) -> vk::Result {
	call("get_physical_device_video_capabilities", |state| {
		// SAFETY: the profile and the output chain are live, and the output is writable.
		unsafe {
			assert_profile(profile.cast());
			let caps = &mut *out;
			caps.min_bitstream_buffer_size_alignment = state.alignment;
			caps.picture_access_granularity = state.granularity;
			caps.min_coded_extent = vk::Extent2D { width: 16, height: 16 };
			caps.max_coded_extent = vk::Extent2D {
				width: 4096,
				height: 4096,
			};
			caps.max_dpb_slots = 2;
			caps.max_active_reference_pictures = 1;
			let head = caps.p_next.cast_const();
			if let Some(decode) = find::<vk::VideoDecodeCapabilitiesKHR<'_>>(head).cast_mut().as_mut() {
				caps.max_dpb_slots = 17;
				caps.max_active_reference_pictures = 16;
				caps.max_coded_extent = vk::Extent2D {
					width: state.decode_extent,
					height: state.decode_extent,
				};
				decode.flags = state.decode_caps;
				if let Some(avc) = find::<vk::VideoDecodeH264CapabilitiesKHR<'_>>(head).cast_mut().as_mut() {
					avc.max_level_idc = StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_6_2;
				} else {
					(*find::<vk::VideoDecodeH265CapabilitiesKHR<'_>>(head).cast_mut()).max_level_idc =
						StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_6_2;
				}
				return;
			}
			let encode = find::<vk::VideoEncodeCapabilitiesKHR<'_>>(head).cast_mut();
			(*encode).rate_control_modes = vk::VideoEncodeRateControlModeFlagsKHR::CBR;
			(*encode).max_rate_control_layers = 1;
			(*encode).max_bitrate = 100_000_000;
			(*encode).supported_encode_feedback_flags = vk::VideoEncodeFeedbackFlagsKHR::from_raw(0b11);
			if let Some(codec) = find::<vk::VideoEncodeH264CapabilitiesKHR<'_>>(head).cast_mut().as_mut() {
				codec.max_level_idc = StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_5_1;
				codec.max_p_picture_l0_reference_count = 1;
				codec.max_qp = 51;
			}
			if let Some(codec) = find::<vk::VideoEncodeH265CapabilitiesKHR<'_>>(head).cast_mut().as_mut() {
				codec.max_level_idc = StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_5_1;
				codec.max_p_picture_l0_reference_count = 1;
				codec.max_qp = 51;
				codec.ctb_sizes = state.ctb_sizes;
				codec.transform_block_sizes = vk::VideoEncodeH265TransformBlockSizeFlagsKHR::from_raw(0b1111);
			}
		}
	})
}

unsafe extern "system" fn get_physical_device_video_format_properties(
	_: vk::PhysicalDevice,
	info: *const vk::PhysicalDeviceVideoFormatInfoKHR<'_>,
	count: *mut u32,
	out: *mut vk::VideoFormatPropertiesKHR<'_>,
) -> vk::Result {
	// SAFETY: the info and its chain are live.
	let usage = unsafe {
		assert_profiles(info.cast());
		(*info).image_usage
	};
	let format = vk::VideoFormatPropertiesKHR {
		format: vk::Format::G8_B8R8_2PLANE_420_UNORM,
		image_type: vk::ImageType::TYPE_2D,
		image_tiling: vk::ImageTiling::OPTIMAL,
		image_usage_flags: usage,
		..Default::default()
	};
	match state(|state| state.call("get_physical_device_video_format_properties")) {
		// SAFETY: the arguments are live.
		Ok(()) => unsafe { list(&[format], count, out) },
		Err(error) => error,
	}
}

unsafe extern "system" fn create_device(
	_: vk::PhysicalDevice,
	info: *const vk::DeviceCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Device,
) -> vk::Result {
	call("create_device", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			chain(info.cast());
			assert!(matches!((*info).queue_create_info_count, 2 | 3));
			out.write(vk::Device::from_raw(state.create("Device", &[], Data::None)));
		}
	})
}

unsafe extern "system" fn destroy_device(raw: vk::Device, _: *const vk::AllocationCallbacks<'_>) {
	state(|state| {
		state.destroy(raw.as_raw(), "Device");
		// Objects do not name their device, so this waits for the last of them.
		if state.objects.values().any(|object| object.kind == "Device") {
			return;
		}
		assert!(state.submissions.iter().all(|it| it.done), "work is pending");
		let live: Vec<_> = state
			.objects
			.values()
			.map(|object| object.kind)
			.filter(|kind| *kind != "Instance")
			.collect();
		assert!(live.is_empty(), "the device outlived by {live:?}");
	});
}

/// A queue's handle is one more than its family.
unsafe extern "system" fn get_device_queue(_: vk::Device, family: u32, _: u32, out: *mut vk::Queue) {
	// SAFETY: the output is live.
	unsafe { out.write(vk::Queue::from_raw(u64::from(family) + 1)) };
}

unsafe extern "system" fn queue_wait_idle(queue: vk::Queue) -> vk::Result {
	if state(|s| std::mem::take(&mut s.fail_idle)) {
		return vk::Result::ERROR_OUT_OF_HOST_MEMORY;
	}
	state(|state| {
		let family = queue.as_raw() as u32 - 1;
		if let Some(last) = state.submissions.iter().rposition(|it| it.queue == family) {
			state.finish(last, true);
		}
	});
	vk::Result::SUCCESS
}

unsafe extern "system" fn queue_submit2(
	queue: vk::Queue,
	count: u32,
	infos: *const vk::SubmitInfo2<'_>,
	fence: vk::Fence,
) -> vk::Result {
	let result = call("queue_submit2", |state| {
		assert_eq!(count, 1);
		// SAFETY: the info and the arrays it points to are live.
		let (command, wait, signal) = unsafe {
			chain(infos.cast());
			let info = &*infos;
			assert_eq!(info.command_buffer_info_count, 1);
			let semaphore = |count: u32, infos: *const vk::SemaphoreSubmitInfo<'_>| {
				(count == 1).then(|| ((*infos).semaphore.as_raw(), (*infos).value))
			};
			(
				(*info.p_command_buffer_infos).command_buffer.as_raw(),
				semaphore(info.wait_semaphore_info_count, info.p_wait_semaphore_infos),
				semaphore(info.signal_semaphore_info_count, info.p_signal_semaphore_infos),
			)
		};
		state.assert_idle(command);
		let Data::Command { recording: false, ops } = &state.object(command).data else {
			panic!("the command is still recording")
		};
		let ops = ops.clone();
		if let Some((semaphore, value)) = signal {
			let used = |it: &Submission| {
				[it.wait, it.signal]
					.into_iter()
					.flatten()
					.any(|it| it.0 == semaphore && it.1 >= value)
			};
			assert!(!state.submissions.iter().any(used), "the timeline goes backwards");
		}
		let mut uses = BTreeSet::new();
		state.closure(command, &mut uses);
		uses.extend([wait, signal].into_iter().flatten().map(|it| it.0));
		if !fence.is_null() {
			let data = &mut state.object(fence.as_raw()).data;
			assert!(
				matches!(data, Data::Fence(Fence::Unsignalled)),
				"the fence was not reset"
			);
			*data = Data::Fence(Fence::Pending);
			uses.insert(fence.as_raw());
		}
		state.submissions.push(Submission {
			queue: queue.as_raw() as u32 - 1,
			uses,
			ops,
			wait,
			signal,
			fence: fence.as_raw(),
			done: false,
		});
	});
	if result == vk::Result::SUCCESS && state(|s| s.lost_submission == Some(s.submissions.len() - 1)) {
		// Device loss can be reported even when the command is pending.
		return vk::Result::ERROR_DEVICE_LOST;
	}
	result
}

unsafe extern "system" fn create_fence(
	_: vk::Device,
	info: *const vk::FenceCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Fence,
) -> vk::Result {
	call("create_fence", |state| {
		// SAFETY: the info and the output are live.
		unsafe {
			chain(info.cast());
			let raw = state.create("Fence", &[], Data::Fence(Fence::Unsignalled));
			out.write(vk::Fence::from_raw(raw));
		}
	})
}

unsafe extern "system" fn reset_fences(_: vk::Device, count: u32, fences: *const vk::Fence) -> vk::Result {
	call("reset_fences", |state| {
		assert_eq!(count, 1);
		// SAFETY: the array has one entry.
		let raw = unsafe { *fences }.as_raw();
		state.assert_idle(raw);
		state.object(raw).data = Data::Fence(Fence::Unsignalled);
	})
}

unsafe extern "system" fn wait_for_fences(
	_: vk::Device,
	count: u32,
	fences: *const vk::Fence,
	_: vk::Bool32,
	_: u64,
) -> vk::Result {
	call("wait_for_fences", |state| {
		assert_eq!(count, 1);
		// SAFETY: the array has one entry.
		let raw = unsafe { *fences }.as_raw();
		if matches!(state.object(raw).data, Data::Fence(Fence::Signalled)) {
			return;
		}
		let index = state.submissions.iter().position(|it| it.fence == raw);
		state.finish(index.expect("nothing signals the fence"), true);
	})
}

unsafe extern "system" fn create_semaphore(
	_: vk::Device,
	info: *const vk::SemaphoreCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Semaphore,
) -> vk::Result {
	call("create_semaphore", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			let kind = find::<vk::SemaphoreTypeCreateInfo<'_>>(info.cast());
			assert_eq!((*kind).semaphore_type, vk::SemaphoreType::TIMELINE);
			let raw = state.create("Semaphore", &[], Data::Semaphore { fd: None });
			out.write(vk::Semaphore::from_raw(raw));
		}
	})
}

unsafe extern "system" fn import_semaphore_fd(
	_: vk::Device,
	info: *const vk::ImportSemaphoreFdInfoKHR<'_>,
) -> vk::Result {
	call("import_semaphore_fd", |state| {
		// SAFETY: the info is live, and a successful import takes the descriptor.
		unsafe {
			let fd = Some(OwnedFd::from_raw_fd((*info).fd));
			state.object((*info).semaphore.as_raw()).data = Data::Semaphore { fd };
		}
	})
}

unsafe extern "system" fn wait_semaphores(_: vk::Device, info: *const vk::SemaphoreWaitInfo<'_>, _: u64) -> vk::Result {
	call("wait_semaphores", |state| {
		// SAFETY: the info and its arrays of one are live.
		let point = unsafe { ((*(*info).p_semaphores).as_raw(), *(*info).p_values) };
		let index = state.signaller(point).expect("nothing signals the semaphore");
		state.finish(index, false);
	})
}

unsafe extern "system" fn create_query_pool(
	_: vk::Device,
	info: *const vk::QueryPoolCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::QueryPool,
) -> vk::Result {
	call("create_query_pool", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			if (*info).query_type == vk::QueryType::RESULT_STATUS_ONLY_KHR {
				assert!(state.decode_status);
				assert_profile((*info).p_next);
				out.write(vk::QueryPool::from_raw(state.create("QueryPool", &[], Data::None)));
				return;
			}
			assert_eq!((*info).query_type, vk::QueryType::VIDEO_ENCODE_FEEDBACK_KHR);
			assert_profile((*info).p_next);
			let feedback = find::<vk::QueryPoolVideoEncodeFeedbackCreateInfoKHR<'_>>((*info).p_next);
			assert_eq!((*feedback).encode_feedback_flags.as_raw(), 0b11);
			assert_eq!(chain((*info).p_next).len(), 4);
			out.write(vk::QueryPool::from_raw(state.create("QueryPool", &[], Data::None)));
		}
	})
}

unsafe extern "system" fn get_query_pool_results(
	_: vk::Device,
	pool: vk::QueryPool,
	_: u32,
	count: u32,
	size: usize,
	out: *mut c_void,
	_: vk::DeviceSize,
	_: vk::QueryResultFlags,
) -> vk::Result {
	call("get_query_pool_results", |state| {
		if (count, size) == (1, 4) {
			state.assert_idle(pool.as_raw());
			// SAFETY: the output has room for the status alone.
			unsafe {
				out.cast::<u32>().write(state.feedback[2]);
			}
			return;
		}
		assert_eq!((count, size), (1, 12));
		state.assert_idle(pool.as_raw());
		// SAFETY: the output has `size` bytes.
		unsafe { out.cast::<[u32; 3]>().write(state.feedback) };
	})
}

unsafe extern "system" fn create_image(
	_: vk::Device,
	info: *const vk::ImageCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Image,
) -> vk::Result {
	call("create_image", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			if (*info).format == vk::Format::G8_B8R8_2PLANE_420_UNORM {
				assert_profiles(info.cast());
			} else {
				assert!(!find::<vk::ExternalMemoryImageCreateInfo<'_>>(info.cast()).is_null());
			}
			out.write(vk::Image::from_raw(state.create("Image", &[], Data::None)));
		}
	})
}

unsafe extern "system" fn create_image_view(
	_: vk::Device,
	info: *const vk::ImageViewCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::ImageView,
) -> vk::Result {
	call("create_image_view", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			chain(info.cast());
			let raw = state.create("ImageView", &[(*info).image.as_raw()], Data::None);
			out.write(vk::ImageView::from_raw(raw));
		}
	})
}

unsafe extern "system" fn get_image_memory_requirements(_: vk::Device, _: vk::Image, out: *mut vk::MemoryRequirements) {
	// SAFETY: the output is live.
	unsafe {
		out.write(vk::MemoryRequirements {
			size: IMAGE_BYTES,
			alignment: 1,
			memory_type_bits: 0b111,
		});
	}
}

unsafe extern "system" fn bind_image_memory(
	_: vk::Device,
	image: vk::Image,
	memory: vk::DeviceMemory,
	_: vk::DeviceSize,
) -> vk::Result {
	call("bind_image_memory", |state| {
		state.object(memory.as_raw());
		state.object(image.as_raw()).uses.insert(memory.as_raw());
	})
}

unsafe extern "system" fn create_buffer(
	_: vk::Device,
	info: *const vk::BufferCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Buffer,
) -> vk::Result {
	call("create_buffer", |state| {
		// SAFETY: the info, its chain, and the output are live.
		unsafe {
			if (*info)
				.usage
				.intersects(vk::BufferUsageFlags::VIDEO_ENCODE_DST_KHR | vk::BufferUsageFlags::VIDEO_DECODE_SRC_KHR)
			{
				assert_profiles(info.cast());
				assert!((*info).size.is_multiple_of(state.alignment));
			}
			let size = (*info).size as usize;
			let raw = state.create("Buffer", &[], Data::Buffer { size, memory: 0 });
			out.write(vk::Buffer::from_raw(raw));
		}
	})
}

unsafe extern "system" fn get_buffer_memory_requirements(
	_: vk::Device,
	buffer: vk::Buffer,
	out: *mut vk::MemoryRequirements,
) {
	let size = state(|state| match state.object(buffer.as_raw()).data {
		Data::Buffer { size, .. } => size,
		_ => panic!("not a buffer"),
	});
	// SAFETY: the output is live.
	unsafe {
		out.write(vk::MemoryRequirements {
			size: size as u64,
			alignment: 1,
			memory_type_bits: 0b111,
		});
	}
}

unsafe extern "system" fn bind_buffer_memory(
	_: vk::Device,
	buffer: vk::Buffer,
	raw: vk::DeviceMemory,
	_: vk::DeviceSize,
) -> vk::Result {
	call("bind_buffer_memory", |state| {
		state.object(raw.as_raw());
		let object = state.object(buffer.as_raw());
		object.uses.insert(raw.as_raw());
		let Data::Buffer { memory, .. } = &mut object.data else {
			panic!("not a buffer")
		};
		*memory = raw.as_raw();
	})
}

unsafe extern "system" fn allocate_memory(
	_: vk::Device,
	info: *const vk::MemoryAllocateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::DeviceMemory,
) -> vk::Result {
	call("allocate_memory", |state| {
		// SAFETY: the info, its chain, and the output are live, and a successful import takes the
		// descriptor.
		unsafe {
			let import = find::<vk::ImportMemoryFdInfoKHR<'_>>(info.cast()).as_ref();
			let size = (*info).allocation_size as usize;
			let bytes = if (*info).memory_type_index == 0 {
				std::ptr::null_mut()
			} else {
				Box::into_raw(Box::<[u8]>::new_uninit_slice(size)).cast()
			};
			let memory = Data::Memory {
				bytes,
				size,
				mapped: false,
				_fd: import.map(|import| OwnedFd::from_raw_fd(import.fd)),
			};
			out.write(vk::DeviceMemory::from_raw(state.create("DeviceMemory", &[], memory)));
		}
	})
}

unsafe extern "system" fn map_memory(
	_: vk::Device,
	raw: vk::DeviceMemory,
	offset: vk::DeviceSize,
	length: vk::DeviceSize,
	_: vk::MemoryMapFlags,
	out: *mut *mut c_void,
) -> vk::Result {
	call("map_memory", |state| {
		state.assert_idle(raw.as_raw());
		let Data::Memory {
			bytes, size, mapped, ..
		} = &mut state.object(raw.as_raw()).data
		else {
			panic!("not memory")
		};
		assert!(!bytes.is_null() && !*mapped, "the memory cannot be mapped");
		assert!(length > 0 && offset + length <= *size as u64);
		*mapped = true;
		// SAFETY: the output is live and the offset within the memory.
		unsafe { out.write(bytes.add(offset as usize).cast()) };
	})
}

unsafe extern "system" fn unmap_memory(_: vk::Device, raw: vk::DeviceMemory) {
	state(|state| {
		let Data::Memory { mapped, .. } = &mut state.object(raw.as_raw()).data else {
			panic!("not memory")
		};
		assert!(std::mem::replace(mapped, false), "the memory is not mapped");
	});
}

unsafe extern "system" fn get_memory_fd_properties(
	_: vk::Device,
	_: vk::ExternalMemoryHandleTypeFlags,
	_: c_int,
	out: *mut vk::MemoryFdPropertiesKHR<'_>,
) -> vk::Result {
	call("get_memory_fd_properties", |_| {
		// SAFETY: the output is live.
		unsafe { (*out).memory_type_bits = 0b1 };
	})
}

unsafe extern "system" fn allocate_command_buffers(
	_: vk::Device,
	info: *const vk::CommandBufferAllocateInfo<'_>,
	out: *mut vk::CommandBuffer,
) -> vk::Result {
	call("allocate_command_buffers", |state| {
		// SAFETY: the info is live and the output has the one entry asked for.
		unsafe {
			assert_eq!((*info).command_buffer_count, 1);
			let command = Data::Command {
				recording: false,
				ops: Vec::new(),
			};
			let raw = state.create("CommandBuffer", &[], command);
			state.object(raw).parent = (*info).command_pool.as_raw();
			out.write(vk::CommandBuffer::from_raw(raw));
		}
	})
}

unsafe extern "system" fn reset_command_pool(
	_: vk::Device,
	pool: vk::CommandPool,
	_: vk::CommandPoolResetFlags,
) -> vk::Result {
	call("reset_command_pool", |state| {
		let commands: Vec<_> = state
			.objects
			.iter()
			.filter(|(_, object)| object.parent == pool.as_raw())
			.map(|(raw, _)| *raw)
			.collect();
		for raw in commands {
			state.assert_idle(raw);
			let object = state.object(raw);
			object.uses.clear();
			object.data = Data::Command {
				recording: false,
				ops: Vec::new(),
			};
		}
	})
}

unsafe extern "system" fn begin_command_buffer(
	command: vk::CommandBuffer,
	_: *const vk::CommandBufferBeginInfo<'_>,
) -> vk::Result {
	call("begin_command_buffer", |state| {
		let Data::Command { recording, ops } = &mut state.object(command.as_raw()).data else {
			panic!("not a command")
		};
		assert!(!*recording && ops.is_empty(), "the command was not reset");
		*recording = true;
	})
}

unsafe extern "system" fn end_command_buffer(command: vk::CommandBuffer) -> vk::Result {
	call("end_command_buffer", |state| {
		let Data::Command { recording, .. } = &mut state.object(command.as_raw()).data else {
			panic!("not a command")
		};
		assert!(std::mem::replace(recording, false), "the command is not recording");
	})
}

unsafe extern "system" fn cmd_pipeline_barrier2(command: vk::CommandBuffer, info: *const vk::DependencyInfo<'_>) {
	state(|state| {
		// SAFETY: the info and the arrays it points to are live.
		unsafe {
			chain(info.cast());
			let info = &*info;
			for index in 0..info.memory_barrier_count as usize {
				chain(info.p_memory_barriers.add(index).cast());
			}
			for index in 0..info.image_memory_barrier_count as usize {
				let barrier = &*info.p_image_memory_barriers.add(index);
				let image = barrier.image.as_raw();
				let op = Op::Barrier {
					image,
					families: (barrier.src_queue_family_index, barrier.dst_queue_family_index),
					layouts: (barrier.old_layout, barrier.new_layout),
				};
				state.record(command, Some(op), &[image]);
			}
		}
	});
}

unsafe extern "system" fn cmd_copy_buffer_to_image(
	command: vk::CommandBuffer,
	buffer: vk::Buffer,
	image: vk::Image,
	_: vk::ImageLayout,
	count: u32,
	_: *const vk::BufferImageCopy,
) {
	assert_eq!(count, 2);
	let buffer = buffer.as_raw();
	state(|state| state.record(command, Some(Op::Copy { buffer }), &[buffer, image.as_raw()]));
}

unsafe extern "system" fn create_compute_pipelines(
	_: vk::Device,
	_: vk::PipelineCache,
	count: u32,
	infos: *const vk::ComputePipelineCreateInfo<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::Pipeline,
) -> vk::Result {
	let result = call("create_compute_pipelines", |state| {
		assert_eq!(count, 1);
		// SAFETY: the info and the output are live.
		unsafe {
			chain(infos.cast());
			state.object((*infos).stage.module.as_raw());
			out.write(vk::Pipeline::from_raw(state.create("Pipeline", &[], Data::None)));
		}
	});
	if result != vk::Result::SUCCESS {
		// SAFETY: as above. A pipeline that failed is null.
		unsafe { out.write(vk::Pipeline::null()) };
	}
	result
}

unsafe extern "system" fn allocate_descriptor_sets(
	_: vk::Device,
	info: *const vk::DescriptorSetAllocateInfo<'_>,
	out: *mut vk::DescriptorSet,
) -> vk::Result {
	call("allocate_descriptor_sets", |state| {
		// SAFETY: the info is live and the output has the one entry asked for.
		unsafe {
			assert_eq!((*info).descriptor_set_count, 1);
			let raw = state.create("DescriptorSet", &[(*(*info).p_set_layouts).as_raw()], Data::None);
			state.object(raw).parent = (*info).descriptor_pool.as_raw();
			out.write(vk::DescriptorSet::from_raw(raw));
		}
	})
}

unsafe extern "system" fn update_descriptor_sets(
	_: vk::Device,
	count: u32,
	writes: *const vk::WriteDescriptorSet<'_>,
	_: u32,
	_: *const vk::CopyDescriptorSet<'_>,
) {
	state(|state| {
		let mut uses = BTreeSet::new();
		let mut set = 0;
		for index in 0..count as usize {
			// SAFETY: the writes, and the one descriptor each points to, are live.
			unsafe {
				let write = &*writes.add(index);
				chain(writes.add(index).cast());
				set = write.dst_set.as_raw();
				if let Some(image) = write.p_image_info.as_ref() {
					uses.extend([image.image_view.as_raw(), image.sampler.as_raw()]);
				}
				if let Some(buffer) = write.p_buffer_info.as_ref() {
					uses.insert(buffer.buffer.as_raw());
				}
			}
		}
		uses.remove(&0);
		state.assert_idle(set);
		state.object(set).uses = uses;
	});
}

unsafe extern "system" fn cmd_bind_pipeline(
	command: vk::CommandBuffer,
	_: vk::PipelineBindPoint,
	pipeline: vk::Pipeline,
) {
	state(|state| state.record(command, None, &[pipeline.as_raw()]));
}

unsafe extern "system" fn cmd_bind_descriptor_sets(
	command: vk::CommandBuffer,
	_: vk::PipelineBindPoint,
	layout: vk::PipelineLayout,
	_: u32,
	count: u32,
	sets: *const vk::DescriptorSet,
	_: u32,
	_: *const u32,
) {
	assert_eq!(count, 1);
	// SAFETY: the array has one entry.
	let set = unsafe { *sets }.as_raw();
	state(|state| state.record(command, None, &[layout.as_raw(), set]));
}

unsafe extern "system" fn cmd_push_constants(
	command: vk::CommandBuffer,
	layout: vk::PipelineLayout,
	_: vk::ShaderStageFlags,
	_: u32,
	size: u32,
	values: *const c_void,
) {
	// SAFETY: the values have `size` bytes.
	let values = unsafe { std::slice::from_raw_parts(values.cast::<u8>(), size as usize) };
	assert!(values.iter().any(|it| *it != 0));
	state(|state| state.record(command, None, &[layout.as_raw()]));
}

unsafe extern "system" fn cmd_dispatch(command: vk::CommandBuffer, _: u32, _: u32, _: u32) {
	state(|state| state.record(command, Some(Op::Convert), &[]));
}

unsafe extern "system" fn create_video_session(
	_: vk::Device,
	info: *const vk::VideoSessionCreateInfoKHR<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::VideoSessionKHR,
) -> vk::Result {
	call("create_video_session", |state| {
		// SAFETY: the info, all it points to, and the output are live.
		unsafe {
			chain(info.cast());
			assert_profile((*info).p_video_profile.cast());
			let _ = (*info).p_std_header_version.read();
			let raw = state.create("VideoSessionKHR", &[], Data::None);
			out.write(vk::VideoSessionKHR::from_raw(raw));
		}
	})
}

unsafe extern "system" fn get_video_session_memory_requirements(
	_: vk::Device,
	_: vk::VideoSessionKHR,
	count: *mut u32,
	out: *mut vk::VideoSessionMemoryRequirementsKHR<'_>,
) -> vk::Result {
	let requirement = |index| {
		vk::VideoSessionMemoryRequirementsKHR::default()
			.memory_bind_index(index)
			.memory_requirements(vk::MemoryRequirements {
				size: 64,
				alignment: 1,
				memory_type_bits: 0b1,
			})
	};
	match state(|state| state.call("get_video_session_memory_requirements")) {
		// SAFETY: the arguments are live.
		Ok(()) => unsafe { list(&[requirement(0), requirement(3)], count, out) },
		Err(error) => error,
	}
}

unsafe extern "system" fn bind_video_session_memory(
	_: vk::Device,
	session: vk::VideoSessionKHR,
	count: u32,
	infos: *const vk::BindVideoSessionMemoryInfoKHR<'_>,
) -> vk::Result {
	call("bind_video_session_memory", |state| {
		for index in 0..count as usize {
			// SAFETY: the array has `count` live entries.
			let memory = unsafe { (*infos.add(index)).memory.as_raw() };
			state.object(memory);
			state.object(session.as_raw()).uses.insert(memory);
		}
	})
}

unsafe extern "system" fn create_video_session_parameters(
	_: vk::Device,
	info: *const vk::VideoSessionParametersCreateInfoKHR<'_>,
	_: *const vk::AllocationCallbacks<'_>,
	out: *mut vk::VideoSessionParametersKHR,
) -> vk::Result {
	call("create_video_session_parameters", |state| {
		// SAFETY: the info, the parameter sets its chain points to, and the output are live.
		unsafe {
			let h264 = find::<vk::VideoEncodeH264SessionParametersCreateInfoKHR<'_>>(info.cast());
			let h265 = find::<vk::VideoEncodeH265SessionParametersCreateInfoKHR<'_>>(info.cast());
			if let Some(create) = find::<vk::VideoDecodeH264SessionParametersCreateInfoKHR<'_>>(info.cast()).as_ref() {
				let add = &*create.p_parameters_add_info;
				let sps = &*add.p_std_sp_ss;
				let _ = (sps.pScalingLists.as_ref(), (*add.p_std_pp_ss).pScalingLists.as_ref());
				assert_eq!(sps.seq_parameter_set_id, (*add.p_std_pp_ss).seq_parameter_set_id);
				if sps.num_ref_frames_in_pic_order_cnt_cycle > 0 {
					let _ = sps.pOffsetForRefFrame.read();
				}
			} else if let Some(create) =
				find::<vk::VideoDecodeH265SessionParametersCreateInfoKHR<'_>>(info.cast()).as_ref()
			{
				let add = &*create.p_parameters_add_info;
				let (vps, sps) = (&*add.p_std_vp_ss, &*add.p_std_sp_ss);
				let _ = (sps.pScalingLists.as_ref(), (*add.p_std_pp_ss).pScalingLists.as_ref());
				assert_eq!(sps.sps_video_parameter_set_id, vps.vps_video_parameter_set_id);
				assert_eq!(
					sps.sps_seq_parameter_set_id,
					(*add.p_std_pp_ss).pps_seq_parameter_set_id
				);
				let _ = (
					vps.pProfileTierLevel.read(),
					vps.pDecPicBufMgr.read(),
					sps.pProfileTierLevel.read(),
					sps.pDecPicBufMgr.read(),
				);
				if sps.num_short_term_ref_pic_sets > 0 {
					let _ = sps.pShortTermRefPicSet.read();
				}
				let _ = sps.pLongTermRefPicsSps.as_ref();
			} else if let Some(create) = h264.as_ref() {
				let add = &*create.p_parameters_add_info;
				let _ = (
					(*add.p_std_sp_ss).pSequenceParameterSetVui.read(),
					add.p_std_pp_ss.read(),
				);
			} else {
				let add = &*(*h265).p_parameters_add_info;
				let (vps, sps) = (&*add.p_std_vp_ss, &*add.p_std_sp_ss);
				let _ = (vps.pProfileTierLevel.read(), vps.pDecPicBufMgr.read());
				let _ = (sps.pProfileTierLevel.read(), sps.pDecPicBufMgr.read());
				let _ = (sps.pSequenceParameterSetVui.read(), add.p_std_pp_ss.read());
			}
			let raw = state.create(
				"VideoSessionParametersKHR",
				&[(*info).video_session.as_raw()],
				Data::None,
			);
			out.write(vk::VideoSessionParametersKHR::from_raw(raw));
		}
	})
}

unsafe extern "system" fn get_encoded_video_session_parameters(
	_: vk::Device,
	info: *const vk::VideoEncodeSessionParametersGetInfoKHR<'_>,
	_: *mut vk::VideoEncodeSessionParametersFeedbackInfoKHR<'_>,
	size: *mut usize,
	out: *mut c_void,
) -> vk::Result {
	call("get_encoded_video_session_parameters", |state| {
		// SAFETY: the info and its chain are live, as is the size, which the output has if any.
		unsafe {
			assert_eq!(chain(info.cast()).len(), 2);
			state.object((*info).video_session_parameters.as_raw());
			if !out.is_null() {
				assert_eq!(size.read(), state.headers.len());
				out.cast::<u8>()
					.copy_from_nonoverlapping(state.headers.as_ptr(), state.headers.len());
			}
			size.write(state.headers.len());
		}
	})
}

unsafe extern "system" fn cmd_reset_query_pool(command: vk::CommandBuffer, pool: vk::QueryPool, _: u32, _: u32) {
	state(|state| state.record(command, None, &[pool.as_raw()]));
}

unsafe extern "system" fn cmd_begin_query(
	command: vk::CommandBuffer,
	pool: vk::QueryPool,
	_: u32,
	_: vk::QueryControlFlags,
) {
	state(|state| state.record(command, None, &[pool.as_raw()]));
}

unsafe extern "system" fn cmd_end_query(command: vk::CommandBuffer, pool: vk::QueryPool, _: u32) {
	state(|state| {
		state.record(command, None, &[]);
		let Data::Command { ops, .. } = &mut state.object(command.as_raw()).data else {
			unreachable!()
		};
		let Some(Op::Encode { query, .. } | Op::Decode { query, .. }) = ops.last_mut() else {
			panic!("the query spans no video command")
		};
		*query = pool.as_raw();
	});
}

/// The bitrate a chain sets, once all of its rate control was read.
///
/// # Safety
///
/// As [`chain`].
unsafe fn bitrate(head: *const c_void) -> Option<u64> {
	// SAFETY: the caller's, and the layers and their chains are as live.
	unsafe {
		let info = find::<vk::VideoEncodeRateControlInfoKHR<'_>>(head).as_ref()?;
		assert_eq!(chain(info.p_next).len(), 1);
		assert_eq!(info.layer_count, 1);
		assert_eq!(chain((*info.p_layers).p_next).len(), 1);
		Some((*info.p_layers).average_bitrate)
	}
}

unsafe extern "system" fn cmd_begin_video_coding(
	command: vk::CommandBuffer,
	info: *const vk::VideoBeginCodingInfoKHR<'_>,
) {
	// SAFETY: the info, its chain, and its slots are live.
	let uses = unsafe {
		bitrate(info.cast());
		let mut uses = vec![
			(*info).video_session.as_raw(),
			(*info).video_session_parameters.as_raw(),
		];
		for index in 0..(*info).reference_slot_count as usize {
			let slot = (*info).p_reference_slots.add(index);
			chain(slot.cast());
			uses.push((*(*slot).p_picture_resource).image_view_binding.as_raw());
		}
		uses
	};
	state(|state| state.record(command, None, &uses));
}

unsafe extern "system" fn cmd_control_video_coding(
	command: vk::CommandBuffer,
	info: *const vk::VideoCodingControlInfoKHR<'_>,
) {
	// SAFETY: the info and its chain are live.
	let rate = unsafe { bitrate(info.cast()) };
	state(|state| state.record(command, Some(rate.map_or(Op::Reset, Op::Rate)), &[]));
}

unsafe extern "system" fn cmd_encode_video(command: vk::CommandBuffer, info: *const vk::VideoEncodeInfoKHR<'_>) {
	// SAFETY: the info, its chain, its slots, and the Standard Video structures they point to are
	// live.
	unsafe {
		let info = &*info;
		let h264 = find::<vk::VideoEncodeH264PictureInfoKHR<'_>>(info.p_next);
		let idr = if let Some(picture) = h264.as_ref() {
			let _ = (*picture.p_nalu_slice_entries).p_std_slice_header.read();
			let std = &*picture.p_std_picture_info;
			assert_eq!(std.pRefLists.is_null(), info.reference_slot_count == 0);
			let _ = std.pRefLists.as_ref().map(|lists| lists.RefPicList0);
			std.flags.IdrPicFlag() == 1
		} else {
			let picture = &*find::<vk::VideoEncodeH265PictureInfoKHR<'_>>(info.p_next);
			let _ = (*picture.p_nalu_slice_segment_entries)
				.p_std_slice_segment_header
				.read();
			let std = &*picture.p_std_picture_info;
			assert_eq!(std.pRefLists.is_null(), info.reference_slot_count == 0);
			let _ = std.pRefLists.as_ref().map(|lists| lists.RefPicList0);
			let _ = std.pShortTermRefPicSet.as_ref().map(|set| set.num_negative_pics);
			std.flags.IrapPicFlag() == 1
		};
		let mut uses = vec![
			info.dst_buffer.as_raw(),
			info.src_picture_resource.image_view_binding.as_raw(),
		];
		let mut slot = |slot: *const vk::VideoReferenceSlotInfoKHR<'_>| {
			let slot = &*slot;
			let h264 = find::<vk::VideoEncodeH264DpbSlotInfoKHR<'_>>(slot.p_next);
			if let Some(h264) = h264.as_ref() {
				let _ = h264.p_std_reference_info.read();
			} else {
				let h265 = find::<vk::VideoEncodeH265DpbSlotInfoKHR<'_>>(slot.p_next);
				let _ = (*h265).p_std_reference_info.read();
			}
			uses.push((*slot.p_picture_resource).image_view_binding.as_raw());
			slot.slot_index
		};
		let setup = slot(info.p_setup_reference_slot);
		let reference = (info.reference_slot_count == 1).then(|| slot(info.p_reference_slots));
		let op = Op::Encode {
			buffer: info.dst_buffer.as_raw(),
			query: 0,
			idr,
			slots: (setup, reference),
		};
		state(|state| state.record(command, Some(op), &uses));
	}
}

unsafe extern "system" fn cmd_end_video_coding(command: vk::CommandBuffer, _: *const vk::VideoEndCodingInfoKHR<'_>) {
	state(|state| state.record(command, None, &[]));
}

/// Finds the function a Vulkan name asks for among typed ones.
macro_rules! resolve {
	($name:expr, $($pfn:ident = $function:ident,)*) => {
		match $name {
			$(name if stringify!($pfn).as_bytes()[4..] == *name => {
				let function: vk::$pfn = $function;
				// SAFETY: the caller casts it back to the type its name has.
				Some(unsafe { std::mem::transmute::<vk::$pfn, unsafe extern "system" fn()>(function) })
			})*
			_ => None,
		}
	};
}

unsafe extern "system" fn get_device_proc_addr(_: vk::Device, name: *const c_char) -> vk::PFN_vkVoidFunction {
	// SAFETY: the name is a C string.
	let name = unsafe { CStr::from_ptr(name) }.to_bytes();
	resolve!(
		name,
		PFN_vkAllocateCommandBuffers = allocate_command_buffers,
		PFN_vkAllocateDescriptorSets = allocate_descriptor_sets,
		PFN_vkAllocateMemory = allocate_memory,
		PFN_vkBeginCommandBuffer = begin_command_buffer,
		PFN_vkBindBufferMemory = bind_buffer_memory,
		PFN_vkBindImageMemory = bind_image_memory,
		PFN_vkBindVideoSessionMemoryKHR = bind_video_session_memory,
		PFN_vkCmdBeginQuery = cmd_begin_query,
		PFN_vkCmdBeginVideoCodingKHR = cmd_begin_video_coding,
		PFN_vkCmdBindDescriptorSets = cmd_bind_descriptor_sets,
		PFN_vkCmdBindPipeline = cmd_bind_pipeline,
		PFN_vkCmdControlVideoCodingKHR = cmd_control_video_coding,
		PFN_vkCmdCopyBufferToImage = cmd_copy_buffer_to_image,
		PFN_vkCmdCopyImageToBuffer = cmd_copy_image_to_buffer,
		PFN_vkCmdDecodeVideoKHR = cmd_decode_video,
		PFN_vkCmdDispatch = cmd_dispatch,
		PFN_vkCmdEncodeVideoKHR = cmd_encode_video,
		PFN_vkCmdEndQuery = cmd_end_query,
		PFN_vkCmdEndVideoCodingKHR = cmd_end_video_coding,
		PFN_vkCmdPipelineBarrier2 = cmd_pipeline_barrier2,
		PFN_vkCmdPushConstants = cmd_push_constants,
		PFN_vkCmdResetQueryPool = cmd_reset_query_pool,
		PFN_vkCreateBuffer = create_buffer,
		PFN_vkCreateCommandPool = create_command_pool,
		PFN_vkCreateComputePipelines = create_compute_pipelines,
		PFN_vkCreateDescriptorPool = create_descriptor_pool,
		PFN_vkCreateDescriptorSetLayout = create_descriptor_set_layout,
		PFN_vkCreateFence = create_fence,
		PFN_vkCreateImage = create_image,
		PFN_vkCreateImageView = create_image_view,
		PFN_vkCreatePipelineLayout = create_pipeline_layout,
		PFN_vkCreateQueryPool = create_query_pool,
		PFN_vkCreateSampler = create_sampler,
		PFN_vkCreateSemaphore = create_semaphore,
		PFN_vkCreateShaderModule = create_shader_module,
		PFN_vkCreateVideoSessionKHR = create_video_session,
		PFN_vkCreateVideoSessionParametersKHR = create_video_session_parameters,
		PFN_vkDestroyBuffer = destroy_buffer,
		PFN_vkDestroyCommandPool = destroy_command_pool,
		PFN_vkDestroyDescriptorPool = destroy_descriptor_pool,
		PFN_vkDestroyDescriptorSetLayout = destroy_descriptor_set_layout,
		PFN_vkDestroyDevice = destroy_device,
		PFN_vkDestroyFence = destroy_fence,
		PFN_vkDestroyImage = destroy_image,
		PFN_vkDestroyImageView = destroy_image_view,
		PFN_vkDestroyPipeline = destroy_pipeline,
		PFN_vkDestroyPipelineLayout = destroy_pipeline_layout,
		PFN_vkDestroyQueryPool = destroy_query_pool,
		PFN_vkDestroySampler = destroy_sampler,
		PFN_vkDestroySemaphore = destroy_semaphore,
		PFN_vkDestroyShaderModule = destroy_shader_module,
		PFN_vkDestroyVideoSessionKHR = destroy_video_session,
		PFN_vkDestroyVideoSessionParametersKHR = destroy_video_session_parameters,
		PFN_vkEndCommandBuffer = end_command_buffer,
		PFN_vkFreeMemory = free_memory,
		PFN_vkGetBufferMemoryRequirements = get_buffer_memory_requirements,
		PFN_vkGetDeviceQueue = get_device_queue,
		PFN_vkGetEncodedVideoSessionParametersKHR = get_encoded_video_session_parameters,
		PFN_vkGetImageMemoryRequirements = get_image_memory_requirements,
		PFN_vkGetMemoryFdPropertiesKHR = get_memory_fd_properties,
		PFN_vkGetQueryPoolResults = get_query_pool_results,
		PFN_vkGetVideoSessionMemoryRequirementsKHR = get_video_session_memory_requirements,
		PFN_vkImportSemaphoreFdKHR = import_semaphore_fd,
		PFN_vkMapMemory = map_memory,
		PFN_vkQueueSubmit2 = queue_submit2,
		PFN_vkQueueWaitIdle = queue_wait_idle,
		PFN_vkResetCommandPool = reset_command_pool,
		PFN_vkResetFences = reset_fences,
		PFN_vkUnmapMemory = unmap_memory,
		PFN_vkUpdateDescriptorSets = update_descriptor_sets,
		PFN_vkWaitForFences = wait_for_fences,
		PFN_vkWaitSemaphores = wait_semaphores,
	)
}

unsafe extern "system" fn get_instance_proc_addr(_: vk::Instance, name: *const c_char) -> vk::PFN_vkVoidFunction {
	// SAFETY: the name is a C string.
	let name = unsafe { CStr::from_ptr(name) }.to_bytes();
	resolve!(
		name,
		PFN_vkCreateDevice = create_device,
		PFN_vkCreateInstance = create_instance,
		PFN_vkDestroyInstance = destroy_instance,
		PFN_vkEnumerateDeviceExtensionProperties = enumerate_device_extension_properties,
		PFN_vkEnumeratePhysicalDevices = enumerate_physical_devices,
		PFN_vkGetDeviceProcAddr = get_device_proc_addr,
		PFN_vkGetPhysicalDeviceFeatures2 = get_physical_device_features2,
		PFN_vkGetPhysicalDeviceFormatProperties2 = get_physical_device_format_properties2,
		PFN_vkGetPhysicalDeviceImageFormatProperties2 = get_physical_device_image_format_properties2,
		PFN_vkGetPhysicalDeviceMemoryProperties = get_physical_device_memory_properties,
		PFN_vkGetPhysicalDeviceProperties2 = get_physical_device_properties2,
		PFN_vkGetPhysicalDeviceQueueFamilyProperties2 = get_physical_device_queue_family_properties2,
		PFN_vkGetPhysicalDeviceVideoCapabilitiesKHR = get_physical_device_video_capabilities,
		PFN_vkGetPhysicalDeviceVideoFormatPropertiesKHR = get_physical_device_video_format_properties,
	)
}

unsafe extern "system" fn cmd_decode_video(command: vk::CommandBuffer, info: *const vk::VideoDecodeInfoKHR<'_>) {
	// SAFETY: the command owns a live chain, its arrays and Standard Video structures.
	unsafe {
		let info = &*info;
		let avc = find::<vk::VideoDecodeH264PictureInfoKHR<'_>>(info.p_next);
		let offsets = if let Some(pic) = avc.as_ref() {
			let _ = pic.p_std_picture_info.read();
			std::slice::from_raw_parts(pic.p_slice_offsets, pic.slice_count as usize)
		} else {
			let pic = &*find::<vk::VideoDecodeH265PictureInfoKHR<'_>>(info.p_next);
			let _ = pic.p_std_picture_info.read();
			std::slice::from_raw_parts(pic.p_slice_segment_offsets, pic.slice_segment_count as usize)
		};
		let buffer = info.src_buffer.as_raw();
		let mut uses = vec![buffer, info.dst_picture_resource.image_view_binding.as_raw()];
		let mut slot = |slot: *const vk::VideoReferenceSlotInfoKHR<'_>| {
			let slot = &*slot;
			if avc.is_null() {
				let s = &*find::<vk::VideoDecodeH265DpbSlotInfoKHR<'_>>(slot.p_next);
				let _ = s.p_std_reference_info.read();
			} else {
				let s = &*find::<vk::VideoDecodeH264DpbSlotInfoKHR<'_>>(slot.p_next);
				let _ = s.p_std_reference_info.read();
			}
			let picture = &*slot.p_picture_resource;
			assert_eq!(slot.slot_index, picture.base_array_layer as i32);
			uses.push(picture.image_view_binding.as_raw());
			slot.slot_index
		};
		let current = slot(info.p_setup_reference_slot);
		let references: Vec<_> = (0..info.reference_slot_count)
			.map(|i| slot(info.p_reference_slots.add(i as usize)))
			.collect();
		assert!(!references.contains(&current));
		let coincident = *(*info.p_setup_reference_slot).p_picture_resource;
		state(|s| {
			let same = info.dst_picture_resource.image_view_binding == coincident.image_view_binding;
			assert_eq!(
				same,
				!s.decode_caps
					.contains(vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_DISTINCT)
			);
			if same {
				assert_eq!(info.dst_picture_resource.base_array_layer, coincident.base_array_layer);
			}
			let op = Op::Decode {
				buffer,
				size: info.src_buffer_range as usize,
				query: 0,
				slots: (current, references),
				offsets: offsets.to_vec(),
			};
			s.record(command, Some(op), &uses);
		});
	}
}

unsafe extern "system" fn cmd_copy_image_to_buffer(
	command: vk::CommandBuffer,
	image: vk::Image,
	layout: vk::ImageLayout,
	buffer: vk::Buffer,
	count: u32,
	regions: *const vk::BufferImageCopy,
) {
	assert_eq!(layout, vk::ImageLayout::TRANSFER_SRC_OPTIMAL);
	assert_eq!(count, 2);
	// SAFETY: the two regions are live for this command.
	let (y, uv) = unsafe { (&*regions, &*regions.add(1)) };
	assert_eq!(y.image_subresource.aspect_mask, vk::ImageAspectFlags::PLANE_0);
	assert_eq!(uv.image_subresource.aspect_mask, vk::ImageAspectFlags::PLANE_1);
	assert_eq!(y.image_extent.width, uv.image_extent.width * 2);
	assert_eq!(y.image_extent.height, uv.image_extent.height * 2);
	assert_eq!(y.image_offset.x, uv.image_offset.x * 2);
	assert_eq!(y.image_offset.y, uv.image_offset.y * 2);
	let luma = y.image_extent.width * y.image_extent.height;
	assert_eq!(uv.buffer_offset, u64::from(luma));
	let buffer = buffer.as_raw();
	let op = Op::Download {
		buffer,
		size: luma as usize * 3 / 2,
	};
	state(|s| s.record(command, Some(op), &[image.as_raw(), buffer]));
}

/// Bound the fuzz driver's allocations to the largest coded side of its seed stream.
/// The first byte chooses an output mode and an optional failing driver call. Each
/// length-prefixed AU then exercises the real parser, DPB, commands and teardown.
pub(crate) fn fuzz_decode(codec: Codec, input: &[u8]) -> bool {
	let Some((&mode, mut input)) = input.split_first() else {
		return false;
	};
	let mock = Mock::new(Vec::new());
	state(|s| {
		s.decode_extent = 64;
		if mode & 1 != 0 {
			s.decode_caps = vk::VideoDecodeCapabilityFlagsKHR::DPB_AND_OUTPUT_COINCIDE;
		}
		s.fail_at = usize::from(mode >> 1).checked_sub(1);
	});
	let Ok(mut decoder) = mock.decoder(codec) else {
		return false;
	};
	let mut count = 0;
	let mut output = Vec::new();
	// One DPB window plus a replacement. This also bounds the mock's submission history.
	while !input.is_empty() && count <= kodecs_h264::dpb::MAX_FRAMES {
		let Some((length, rest)) = input.split_first_chunk::<2>() else {
			return false;
		};
		let Some((au, rest)) = rest.split_at_checked(usize::from(u16::from_le_bytes(*length))) else {
			return false;
		};
		let Ok(frames) = decoder.decode(au, count as u64) else {
			return false;
		};
		output.extend(frames);
		input = rest;
		count += 1;
	}
	output.extend(decoder.flush());
	let mut tags = BTreeSet::new();
	for f in output {
		assert!(f.timestamp < count as u64 && tags.insert(f.timestamp));
		assert_eq!(f.data.len(), (f.width * f.height * 3 / 2) as usize);
		assert!(f.data.iter().all(|&byte| byte == 0x7b));
	}
	!tags.is_empty()
}
