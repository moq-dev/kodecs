//! Media Foundation helpers shared by the encoder and decoder.
use crate::{Codec, Error, policy};
use std::{
	alloc::Layout,
	ffi::c_void,
	marker::PhantomData,
	mem::{ManuallyDrop, MaybeUninit},
	ops::Deref,
	ptr,
};
use windows::{
	Win32::{
		Graphics::Direct3D11::ID3D11Device,
		Media::MediaFoundation::{
			IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, IMFShutdown, IMFTransform,
			MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
			MF_MT_SUBTYPE, MF_VERSION, MFCreateDXGIDeviceManager, MFCreateMediaType, MFCreateMemoryBuffer,
			MFCreateSample, MFMediaType_Video, MFSTARTUP_FULL, MFSampleExtension_Discontinuity, MFShutdown, MFStartup,
			MFT_ENUM_FLAG, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFT_MESSAGE_SET_D3D_MANAGER, MFT_MESSAGE_TYPE,
			MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
			MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_HEVC,
		},
		System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
	},
	core::{GUID, Interface},
};

mod d3d11;
mod decode;
mod encode;
mod events;
#[cfg(test)]
mod test;

pub use d3d11::Texture;
pub use decode::{DecodedFrame, Decoder};
pub use encode::Encoder;

/// Name the call that failed.
fn win(operation: &'static str) -> impl Fn(windows::core::Error) -> Error {
	move |error| Error::Windows {
		operation,
		code: error.code().0,
	}
}

fn subtype(codec: Codec) -> GUID {
	match codec {
		Codec::H264 => MFVideoFormat_H264,
		Codec::H265 => MFVideoFormat_HEVC,
	}
}

/// Pack a size or ratio the way Media Foundation attributes hold one.
fn pack(high: u32, low: u32) -> u64 {
	u64::from(high) << 32 | u64::from(low)
}

/// This thread's COM apartment and Media Foundation reference, both given back on
/// the thread that took them. Owners declare it
/// last, so every other Media Foundation object is released first.
struct Com {
	started: bool,
	_not_send: PhantomData<*mut ()>,
}

impl Com {
	fn new() -> Result<Self, Error> {
		// SAFETY: drop balances the call on this thread, which a !Send `Com` stays on.
		unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
			.ok()
			.map_err(win("CoInitializeEx"))?;
		let mut com = Self {
			started: false,
			_not_send: PhantomData,
		};
		// SAFETY: COM is initialized, and drop balances the call once it succeeds.
		unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(win("MFStartup"))?;
		com.started = true;
		Ok(com)
	}
}

impl Drop for Com {
	fn drop(&mut self) {
		// SAFETY: each call balances one that succeeded in `new`.
		unsafe {
			if self.started {
				let _ = MFShutdown();
			}
			CoUninitialize();
		}
	}
}

/// A locked buffer, unlocked on drop.
struct Lock<'a> {
	buffer: &'a IMFMediaBuffer,
	data: *mut u8,
	max: usize,
	current: usize,
}

impl<'a> Lock<'a> {
	fn new(buffer: &'a IMFMediaBuffer) -> Result<Self, Error> {
		let (mut data, mut max, mut current) = (ptr::null_mut(), 0, 0);
		// SAFETY: the out pointers are live, and drop balances the lock.
		unsafe { buffer.Lock(&mut data, Some(&mut max), Some(&mut current)) }.map_err(win("IMFMediaBuffer::Lock"))?;
		let lock = Self {
			buffer,
			data,
			max: max as usize,
			current: current as usize,
		};
		if lock.data.is_null() || lock.current > lock.max || lock.max > isize::MAX as usize {
			return Err(Error::Driver("Media Foundation locked an invalid buffer"));
		}
		Ok(lock)
	}

	fn read(&self) -> &[u8] {
		// SAFETY: the lock maps `max` bytes at `data`, which `new` checked is not null
		// and at most `isize::MAX`, and `current` is within them.
		unsafe { std::slice::from_raw_parts(self.data, self.current) }
	}

	/// The first `len` bytes, which a new buffer does not initialize.
	fn write(&mut self, len: usize) -> Result<&mut [MaybeUninit<u8>], Error> {
		if len > self.max {
			return Err(Error::Driver("Media Foundation buffer too small"));
		}
		// SAFETY: `len` is within the `max` mapped bytes, which `MFCreateMemoryBuffer`
		// allocated and `new` checked, and `&mut self` excludes any other view of them.
		// `MaybeUninit` claims nothing about their contents.
		Ok(unsafe { std::slice::from_raw_parts_mut(self.data.cast::<MaybeUninit<u8>>(), len) })
	}
}

impl Drop for Lock<'_> {
	fn drop(&mut self) {
		// SAFETY: balances the lock taken in `new`.
		let _ = unsafe { self.buffer.Unlock() };
	}
}

/// A system-memory buffer holding `parts` one after another, which add up to `len` bytes.
fn memory<'a>(len: usize, parts: impl IntoIterator<Item = &'a [u8]>) -> Result<IMFMediaBuffer, Error> {
	let size = u32::try_from(len).map_err(|_| Error::Invalid("input exceeds a Media Foundation buffer"))?;
	// SAFETY: takes no pointers.
	let buffer = unsafe { MFCreateMemoryBuffer(size) }.map_err(win("MFCreateMemoryBuffer"))?;
	policy::fill(Lock::new(&buffer)?.write(len)?, parts)?;
	// SAFETY: `size` is the allocated length, which `fill` initialized.
	unsafe { buffer.SetCurrentLength(size) }.map_err(win("SetCurrentLength"))?;
	Ok(buffer)
}

/// Take every value out of an array a COM call returned, and free it.
///
/// # Safety
///
/// `values` is null or a task allocation of `count` initialized values, and the
/// caller owns both it and them.
unsafe fn take_array<T>(values: *mut T, count: u32) -> Result<Vec<T>, Error> {
	if values.is_null() {
		return Ok(Vec::new());
	}
	// No allocation passes `isize::MAX` bytes, and no pointer may move further.
	let taken = match Layout::array::<T>(count as usize) {
		// SAFETY: `values` holds `count` values. Reading each once moves it out.
		Ok(_) => Ok((0..count as usize)
			.map(|index| unsafe { values.add(index).read() })
			.collect()),
		Err(_) => Err(Error::Driver("Media Foundation returned an impossibly long array")),
	};
	// SAFETY: the caller owns the task allocation, and nothing reads it again.
	unsafe { CoTaskMemFree(Some(values.cast::<c_void>())) };
	taken
}

/// An input sample. `restarted` marks the first of a new stream after a drain.
fn sample(buffer: &IMFMediaBuffer, time: i64, duration: i64, restarted: bool) -> Result<IMFSample, Error> {
	// SAFETY: the sample is live and takes its own reference to the buffer.
	unsafe {
		let sample = MFCreateSample().map_err(win("MFCreateSample"))?;
		sample.AddBuffer(buffer).map_err(win("AddBuffer"))?;
		sample.SetSampleTime(time).map_err(win("SetSampleTime"))?;
		sample.SetSampleDuration(duration).map_err(win("SetSampleDuration"))?;
		if restarted {
			sample
				.SetUINT32(&MFSampleExtension_Discontinuity, 1)
				.map_err(win("mark discontinuity"))?;
		}
		Ok(sample)
	}
}

/// A video media type with its subtype and frame size.
fn media_type(subtype: &GUID, width: u32, height: u32) -> Result<IMFMediaType, Error> {
	// SAFETY: the media type is live and copies each attribute.
	unsafe {
		let media = MFCreateMediaType().map_err(win("MFCreateMediaType"))?;
		media
			.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
			.map_err(win("set major type"))?;
		media.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(win("set subtype"))?;
		media
			.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))
			.map_err(win("set frame size"))?;
		Ok(media)
	}
}

/// What one `ProcessOutput` call did.
enum Step {
	/// Produced a sample, or succeeded without one.
	Output(Option<IMFSample>),
	NeedInput,
	StreamChange,
}

/// An activated transform, which Media Foundation wants shut down before release.
struct Mft(IMFTransform);

impl Deref for Mft {
	type Target = IMFTransform;

	fn deref(&self) -> &IMFTransform {
		&self.0
	}
}

impl Drop for Mft {
	fn drop(&mut self) {
		// Synchronous MFTs need no shutdown and lack the interface.
		if let Ok(shutdown) = self.0.cast::<IMFShutdown>() {
			// SAFETY: the MFT is live, and its `Com` drops later.
			let _ = unsafe { shutdown.Shutdown() };
		}
	}
}

impl Mft {
	/// Activate the first MFT converting `input` to `output` that `setup` accepts.
	/// The preferred one may belong to another GPU than the caller's device, or
	/// refuse a size the next one takes. Fails with the preferred one's error.
	fn activate<T>(
		category: GUID,
		flags: MFT_ENUM_FLAG,
		input: GUID,
		output: GUID,
		setup: impl Fn(&Self) -> Result<T, Error>,
	) -> Result<(Self, T), Error> {
		let mut failure = None;
		for activate in Self::list(category, flags, input, output)? {
			match Self::new(&activate).and_then(|mft| setup(&mft).map(|state| (mft, state))) {
				Ok(ready) => return Ok(ready),
				Err(error) => failure = failure.or(Some(error)),
			}
		}
		Err(failure.unwrap_or(Error::Unsupported("no Media Foundation MFT for this codec")))
	}

	/// Every MFT converting `input` to `output`, in the order `flags` asks for.
	fn list(category: GUID, flags: MFT_ENUM_FLAG, input: GUID, output: GUID) -> Result<Vec<IMFActivate>, Error> {
		let info = |subtype| MFT_REGISTER_TYPE_INFO {
			guidMajorType: MFMediaType_Video,
			guidSubtype: subtype,
		};
		let (input, output) = (info(input), info(output));
		let mut list: *mut Option<IMFActivate> = ptr::null_mut();
		let mut count = 0;
		// SAFETY: the filters and out pointers live through the call.
		unsafe { MFTEnumEx(category, flags, Some(&input), Some(&output), &mut list, &mut count) }
			.map_err(win("MFTEnumEx"))?;
		// SAFETY: the call returned `count` owned references in one task allocation.
		let listed = unsafe { take_array(list, count) }?;
		Ok(listed.into_iter().flatten().collect())
	}

	/// Activate a listed MFT. The caller holds a `Com`.
	fn new(activate: &IMFActivate) -> Result<Self, Error> {
		// SAFETY: the activation object is live and COM is initialized.
		unsafe { activate.ActivateObject::<IMFTransform>() }
			.map(Self)
			.map_err(win("activate MFT"))
	}

	/// The PCI vendor of a hardware MFT, such as `VEN_8086`.
	fn vendor(&self) -> Option<String> {
		let (mut text, mut len) = ([0; 16], 0);
		// SAFETY: the MFT is live, and the out buffers live through the calls.
		unsafe {
			self.GetAttributes()
				.and_then(|attributes| {
					attributes.GetString(&MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, &mut text, Some(&mut len))
				})
				.ok()?;
		}
		String::from_utf16(text.get(..len as usize)?).ok()
	}

	fn message(&self, message: MFT_MESSAGE_TYPE, operation: &'static str) -> Result<(), Error> {
		// SAFETY: only `bind` sends a message whose parameter is a pointer.
		unsafe { self.ProcessMessage(message, 0) }.map_err(win(operation))
	}

	/// Run the MFT on `device`. The returned manager must outlive the MFT's use of it.
	fn bind(&self, device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, Error> {
		d3d11::protect(device)?;
		let (mut token, mut manager) = (0, None);
		// SAFETY: the out pointers are live, `token` came with the manager, and the
		// MFT takes its own reference to the manager passed by pointer.
		unsafe {
			MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(win("MFCreateDXGIDeviceManager"))?;
			let manager = manager.ok_or(Error::Driver("null DXGI device manager"))?;
			manager
				.ResetDevice(device, token)
				.map_err(win("IMFDXGIDeviceManager::ResetDevice"))?;
			self.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)
				.map_err(win("bind the Direct3D 11 device"))?;
			Ok(manager)
		}
	}

	/// Pull one output, allocating its sample if the MFT does not.
	fn output(&self) -> Result<Step, Error> {
		// SAFETY: takes no pointers.
		let info = unsafe { self.GetOutputStreamInfo(0) }.map_err(win("GetOutputStreamInfo"))?;
		let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
		let provided = if info.dwFlags & provides as u32 != 0 {
			None
		} else {
			// SAFETY: the sample is live and takes its own reference to the buffer.
			unsafe {
				let buffer = MFCreateMemoryBuffer(info.cbSize).map_err(win("MFCreateMemoryBuffer"))?;
				let sample = MFCreateSample().map_err(win("MFCreateSample"))?;
				sample.AddBuffer(&buffer).map_err(win("AddBuffer"))?;
				Some(sample)
			}
		};
		let mut data = [MFT_OUTPUT_DATA_BUFFER {
			pSample: ManuallyDrop::new(provided),
			..Default::default()
		}];
		let mut status = 0;
		// SAFETY: the buffers and status live through the call.
		let result = unsafe { self.ProcessOutput(0, &mut data, &mut status) };
		let [data] = data;
		// Both slots are ours to release whatever the call returned.
		let sample = ManuallyDrop::into_inner(data.pSample);
		drop(ManuallyDrop::into_inner(data.pEvents));
		match result {
			Ok(()) => Ok(Step::Output(sample)),
			Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Step::NeedInput),
			Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Step::StreamChange),
			Err(error) => Err(win("ProcessOutput")(error)),
		}
	}
}

/// Restore the timestamp submitted with the picture in `sample`.
fn timestamp(timestamps: &mut policy::Timestamps, sample: &IMFSample) -> Result<i64, Error> {
	// SAFETY: the sample is live.
	let time = unsafe { sample.GetSampleTime() }.ok();
	timestamps
		.take(time)
		.ok_or(Error::Driver("the MFT returned more pictures than it was given"))
}
