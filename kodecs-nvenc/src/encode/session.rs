//! An open NVENC session and the driver calls [`Encoder`](super::Encoder) makes on it.

use std::{
	ffi::{CStr, c_char, c_int, c_void},
	ptr, slice,
	sync::{Arc, Mutex},
};

use super::{Error, api::EncodeAPI};
use crate::{
	EncodeError, ErrorKind,
	cuda::{self, Device},
	result::StatusExt,
	sys::nvEncodeAPI::{
		GUID, NV_ENC_BUFFER_FORMAT, NV_ENC_CAPS, NV_ENC_CAPS_PARAM, NV_ENC_CAPS_PARAM_VER, NV_ENC_CONFIG,
		NV_ENC_CONFIG_VER, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_BITSTREAM_BUFFER_VER, NV_ENC_DEVICE_TYPE,
		NV_ENC_INITIALIZE_PARAMS, NV_ENC_INPUT_RESOURCE_TYPE, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_BITSTREAM_VER,
		NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_MAP_INPUT_RESOURCE_VER, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
		NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER, NV_ENC_PIC_TYPE, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER,
		NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTER_RESOURCE_VER, NV_ENC_TUNING_INFO, NVENCAPI_VERSION, NVENCSTATUS,
	},
};

/// A bitstream the caller can retry copying until it unlocks the output.
pub(super) struct Locked {
	bytes: *const u8,
	len: usize,
	kind: NV_ENC_PIC_TYPE,
}

#[cfg(test)]
std::thread_local! {
	pub(super) static FAIL_RESERVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A failed driver call.
#[derive(Debug, Clone)]
pub(super) struct Failure {
	pub(super) call: &'static str,
	pub(super) error: EncodeError,
}

impl From<Failure> for Error {
	fn from(Failure { call, error }: Failure) -> Self {
		Self::Call { call, error }
	}
}

/// The driver reported success, but `reason` makes its answer unusable.
pub(super) fn invalid_handle(call: &'static str, reason: &str) -> Failure {
	Failure {
		call,
		error: EncodeError::new(ErrorKind::InvalidPtr, Some(reason.into())),
	}
}

/// Successful calls must return a usable handle.
fn handle(call: &'static str, raw: *mut c_void) -> Result<*mut c_void, Failure> {
	if raw.is_null() {
		Err(invalid_handle(call, "the driver returned a null handle"))
	} else {
		Ok(raw)
	}
}

/// Copy the driver's message, which is null or empty when it has none.
///
/// # Safety
///
/// A non-null `message` must point at a NUL-terminated string that outlives the call.
unsafe fn message(message: *const c_char) -> Option<String> {
	if message.is_null() {
		return None;
	}
	// SAFETY: the caller vouches for the string.
	let message = unsafe { CStr::from_ptr(message) }.to_string_lossy().into_owned();
	Some(message).filter(|message| !message.is_empty())
}

/// An encode session. Dropping it destroys it, now or once no other session is open.
pub(super) struct Session {
	raw: *mut c_void,
	pub(super) api: &'static EncodeAPI,
	/// The session runs in its context.
	pub(super) device: Arc<dyn Device>,
	role: Role,
}

/// What a session is to the driver's worker, which [`Sessions`] is about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
	/// It is not initialized, so the worker does not know it.
	Opened,
	/// It was initialized while no other was, so the worker reads it.
	Starter,
	/// It was initialized beside others.
	Follower,
}

/// The sessions initialized in this process.
///
/// Initializing the first makes the driver start a libnvcuvid worker, which reads that session about a
/// second later. On driver 580.196.07 it does so even after the session is destroyed, if another is
/// initialized by then (#493). So a starter dropped before the others is parked, and destroyed after
/// them. Destroying the last one is safe at any time, even if another opens right after. One that is
/// only opened, or that the driver refuses to initialize, starts no worker and is none of its business,
/// even if it was opened first.
///
/// Holding the lock while initializing and destroying keeps this order the driver's own.
struct Sessions {
	/// Those not yet dropped.
	live: usize,
	/// The starter, once dropped before the others.
	parked: Option<Parked>,
}

/// A flushed session with nothing left to do but destroy it.
struct Parked {
	raw: *mut c_void,
	api: &'static EncodeAPI,
	/// Keeps the context the session runs in.
	_device: Arc<dyn Device>,
}

// SAFETY: a session may be used from any one thread at a time, and `NvEncDestroyEncoder` needs no
// context current. The thread that parked it is done with it, and whoever takes it out holds the
// lock and only destroys it. The function table and the device are `Sync`.
unsafe impl Send for Parked {}

impl Sessions {
	const NONE: Self = Self { live: 0, parked: None };

	/// Run `f` with every other open, initialization, and destroy held off.
	#[cfg(not(test))]
	fn with<R>(f: impl FnOnce(&mut Self) -> R) -> R {
		static SESSIONS: Mutex<Sessions> = Mutex::new(Sessions::NONE);
		f(&mut cuda::lock(&SESSIONS))
	}

	/// Each unit test's thread has a mock driver of its own, so it has its own sessions too. The
	/// ones on the real driver take turns, each with a single session.
	#[cfg(test)]
	fn with<R>(f: impl FnOnce(&mut Self) -> R) -> R {
		thread_local! {
			static SESSIONS: Mutex<Sessions> = const { Mutex::new(Sessions::NONE) };
		}
		SESSIONS.with(|sessions| f(&mut cuda::lock(sessions)))
	}
}

impl Session {
	pub(super) fn open(api: &'static EncodeAPI, device: Arc<dyn Device>) -> Result<Self, Failure> {
		let mut params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
			version: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
			deviceType: NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
			apiVersion: NVENCAPI_VERSION,
			device: device.context().cast(),
			..Default::default()
		};
		Sessions::with(|_| {
			let mut raw = ptr::null_mut();
			// SAFETY: `device` keeps the context for the session, and the driver uses both pointers only
			// during the call.
			let opened = unsafe { (api.open_encode_session_ex)(&mut params, &mut raw) }.result();
			let error = match opened {
				Ok(()) => {
					return Ok(Self {
						raw: handle("NvEncOpenEncodeSessionEx", raw)?,
						api,
						device,
						role: Role::Opened,
					});
				}
				// NVENC wants whatever a failed open left behind destroyed.
				Err(error) if raw.is_null() => error,
				// SAFETY: the driver handed out `raw`, and nothing else uses it.
				Err(error) => match unsafe { (api.destroy_encoder)(raw) }.result() {
					Ok(()) => error,
					Err(cleanup) => error.with_cleanup(cleanup),
				},
			};
			Err(Failure {
				call: "NvEncOpenEncodeSessionEx",
				error,
			})
		})
	}

	/// Set the session up to encode, once.
	///
	/// # Safety
	///
	/// `params` must point at live settings.
	pub(super) unsafe fn initialize(&mut self, params: &mut NV_ENC_INITIALIZE_PARAMS) -> Result<(), Failure> {
		debug_assert!(self.role == Role::Opened, "initialized twice");
		Sessions::with(|sessions| {
			// SAFETY: the session is open, and the caller vouches for `params`.
			self.check("NvEncInitializeEncoder", unsafe {
				(self.api.initialize_encoder)(self.raw, params)
			})?;
			self.role = match sessions.live {
				0 => Role::Starter,
				_ => Role::Follower,
			};
			sessions.live += 1;
			Ok(())
		})
	}

	/// The handle every call takes.
	pub(super) fn raw(&self) -> *mut c_void {
		self.raw
	}

	/// Fail with `call`'s name and the driver's reason unless it succeeded.
	pub(super) fn check(&self, call: &'static str, status: NVENCSTATUS) -> Result<(), Failure> {
		status
			.with_message(|| {
				// SAFETY: the session is open and this message lasts until the next call on it.
				unsafe { message((self.api.get_last_error_string)(self.raw)) }
			})
			.map_err(|error| Failure { call, error })
	}

	/// Supported codec GUIDs reported by the driver for this session.
	pub(super) fn encode_guids(&self) -> Result<Vec<GUID>, Failure> {
		self.collect_guids(
			"NvEncGetEncodeGUIDCount",
			"NvEncGetEncodeGUIDs",
			"the driver returned more GUIDs than requested",
			// SAFETY: the session is open, and `count` is valid for the call.
			|count| unsafe { (self.api.get_encode_guid_count)(self.raw, count) },
			// SAFETY: the session is open, and `buf` has `size` initialized elements.
			|buf, size, returned| unsafe { (self.api.get_encode_guids)(self.raw, buf, size, returned) },
		)
	}

	/// Supported profile GUIDs reported by the driver for `codec`.
	pub(super) fn profile_guids(&self, codec: GUID) -> Result<Vec<GUID>, Failure> {
		self.collect_guids(
			"NvEncGetEncodeProfileGUIDCount",
			"NvEncGetEncodeProfileGUIDs",
			"the driver returned more profile GUIDs than requested",
			// SAFETY: the session is open, and `count` is valid for the call.
			|count| unsafe { (self.api.get_encode_profile_guid_count)(self.raw, codec, count) },
			// SAFETY: the session is open, and `buf` has `size` initialized elements.
			|buf, size, returned| unsafe { (self.api.get_encode_profile_guids)(self.raw, codec, buf, size, returned) },
		)
	}

	fn collect_guids(
		&self,
		count_call: &'static str,
		list_call: &'static str,
		overflow_reason: &str,
		get_count: impl FnOnce(*mut u32) -> NVENCSTATUS,
		get_list: impl FnOnce(*mut GUID, u32, *mut u32) -> NVENCSTATUS,
	) -> Result<Vec<GUID>, Failure> {
		let mut count = 0;
		self.check(count_call, get_count(&mut count))?;
		if count == 0 {
			return Ok(Vec::new());
		}
		let capacity = usize::try_from(count).map_err(|_| super::allocation(list_call))?;
		let mut guids = Vec::new();
		guids
			.try_reserve_exact(capacity)
			.map_err(|_| super::allocation(list_call))?;
		guids.resize(capacity, GUID::default());
		let mut returned = 0;
		self.check(list_call, get_list(guids.as_mut_ptr(), count, &mut returned))?;
		if returned > count {
			return Err(invalid_handle(list_call, overflow_reason));
		}
		guids.truncate(returned as usize);
		Ok(guids)
	}

	pub(super) fn caps(&self, codec: GUID, cap: NV_ENC_CAPS) -> Result<c_int, Failure> {
		let mut param = NV_ENC_CAPS_PARAM {
			version: NV_ENC_CAPS_PARAM_VER,
			capsToQuery: cap,
			..Default::default()
		};
		let mut value = 0;
		// SAFETY: the session is open, and the driver uses both pointers only during the call.
		self.check("NvEncGetEncodeCaps", unsafe {
			(self.api.get_encode_caps)(self.raw, codec, &mut param, &mut value)
		})?;
		Ok(value)
	}

	/// The driver's settings for a codec, preset, and tuning.
	pub(super) fn preset(
		&self,
		codec: GUID,
		preset: GUID,
		tuning: NV_ENC_TUNING_INFO,
	) -> Result<Box<NV_ENC_CONFIG>, Failure> {
		let mut params = Box::new(NV_ENC_PRESET_CONFIG {
			version: NV_ENC_PRESET_CONFIG_VER,
			presetCfg: NV_ENC_CONFIG {
				version: NV_ENC_CONFIG_VER,
				..Default::default()
			},
			..Default::default()
		});
		// SAFETY: the session is open, and the driver uses `params` only during the call.
		self.check("NvEncGetEncodePresetConfigEx", unsafe {
			(self.api.get_encode_preset_config_ex)(self.raw, codec, preset, tuning, &mut *params)
		})?;
		Ok(Box::new(params.presetCfg))
	}

	pub(super) fn create_output(&self) -> Result<*mut c_void, Failure> {
		let mut params = NV_ENC_CREATE_BITSTREAM_BUFFER {
			version: NV_ENC_CREATE_BITSTREAM_BUFFER_VER,
			..Default::default()
		};
		// SAFETY: the session is open, and the driver uses `params` only during the call.
		self.check("NvEncCreateBitstreamBuffer", unsafe {
			(self.api.create_bitstream_buffer)(self.raw, &mut params)
		})?;
		handle("NvEncCreateBitstreamBuffer", params.bitstreamBuffer)
	}

	/// Copy a picture or discard it on drop. None keeps the output locked
	/// for retry, with neither its contents nor the input mapping consumed.
	///
	/// # Safety
	///
	/// `output` must hold an accepted picture. Any pending lock must belong to
	/// that output on this session, and remain exclusive until unlocked here.
	pub(super) unsafe fn read(
		&self,
		output: *mut c_void,
		pending: &mut Option<Locked>,
		mut data: Option<&mut Vec<u8>>,
	) -> Result<Option<NV_ENC_PIC_TYPE>, Failure> {
		let locked = match pending.take() {
			Some(locked) => locked,
			None => {
				let mut lock = NV_ENC_LOCK_BITSTREAM {
					version: NV_ENC_LOCK_BITSTREAM_VER,
					outputBitstream: output,
					// A blocking lock waits for the complete picture.
					..Default::default()
				};
				// SAFETY: the session is open, and the caller vouches for `output`.
				self.check("NvEncLockBitstream", unsafe {
					(self.api.lock_bitstream)(self.raw, &mut lock)
				})?;
				Locked {
					bytes: lock.bitstreamBufferPtr.cast(),
					len: lock.bitstreamSizeInBytes as usize,
					kind: lock.pictureType,
				}
			}
		};
		let Locked { bytes, len, kind } = locked;
		let start = data.as_ref().map_or(0, |v| v.len());
		let invalid =
			len != 0 && (bytes.is_null() || len > isize::MAX as usize || bytes.addr().checked_add(len).is_none());
		if !invalid
			&& len != 0
			&& let Some(out) = data.as_mut()
		{
			#[cfg(test)]
			let reserve = if FAIL_RESERVE.replace(false) { usize::MAX } else { len };
			#[cfg(not(test))]
			let reserve = len;
			if out.try_reserve(reserve).is_err() {
				*pending = Some(locked);
				return Ok(None);
			}
			// SAFETY: the driver keeps these bytes until unlock, including across retries.
			out.extend_from_slice(unsafe { slice::from_raw_parts(bytes, len) });
		}
		// SAFETY: `output` was locked above, and nothing refers to its bytes any more.
		self.check("NvEncUnlockBitstream", unsafe {
			(self.api.unlock_bitstream)(self.raw, output)
		})
		.inspect_err(|_| {
			if let Some(out) = data {
				out.truncate(start);
			}
		})?;
		if invalid {
			return Err(invalid_handle("NvEncLockBitstream", "the picture is at a null address"));
		}
		Ok(Some(kind))
	}

	/// Register `buffer` as an input of pictures `width` pixels wide.
	///
	/// # Safety
	///
	/// `buffer` must be in this session's context, and its memory must last until
	/// [`unregister`](Self::unregister) succeeds.
	pub(super) unsafe fn register(&self, buffer: &cuda::Buffer, width: u32) -> Result<*mut c_void, Failure> {
		let mut params = NV_ENC_REGISTER_RESOURCE {
			version: NV_ENC_REGISTER_RESOURCE_VER,
			resourceType: NV_ENC_INPUT_RESOURCE_TYPE::NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR,
			width,
			// NVENC looks for the chroma after this many rows, and encodes only the session's.
			height: buffer.height(),
			pitch: buffer.pitch(),
			resourceToRegister: ptr::without_provenance_mut(
				usize::try_from(buffer.address_raw())
					.map_err(|_| invalid_handle("NvEncRegisterResource", "the input's address exceeds a pointer"))?,
			),
			bufferFormat: NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12,
			..Default::default()
		};
		// SAFETY: the session is open, and the caller vouches for the memory.
		self.check("NvEncRegisterResource", unsafe {
			(self.api.register_resource)(self.raw, &mut params)
		})?;
		Ok(params.registeredResource)
	}

	/// # Safety
	///
	/// `registered` must come from [`register`](Self::register) on this session, not be mapped, and
	/// never be used again.
	pub(super) unsafe fn unregister(&self, registered: *mut c_void) -> Result<(), Failure> {
		// SAFETY: the session is open, and the caller gives the registration up.
		self.check("NvEncUnregisterResource", unsafe {
			(self.api.unregister_resource)(self.raw, registered)
		})
	}

	/// Let the driver read an input, once CUDA work on the default stream finishes.
	///
	/// # Safety
	///
	/// `registered` must come from [`register`](Self::register) on this session, and nothing may
	/// write its memory until [`unmap`](Self::unmap) succeeds.
	pub(super) unsafe fn map(&self, registered: *mut c_void) -> Result<*mut c_void, Failure> {
		let mut params = NV_ENC_MAP_INPUT_RESOURCE {
			version: NV_ENC_MAP_INPUT_RESOURCE_VER,
			registeredResource: registered,
			..Default::default()
		};
		// SAFETY: the session is open and `registered` belongs to it.
		self.check("NvEncMapInputResource", unsafe {
			(self.api.map_input_resource)(self.raw, &mut params)
		})?;
		Ok(params.mappedResource)
	}

	/// # Safety
	///
	/// `mapped` must come from [`map`](Self::map) on this session, and never be used again.
	pub(super) unsafe fn unmap(&self, mapped: *mut c_void) -> Result<(), Failure> {
		// SAFETY: the session is open, and the caller gives the mapping up.
		self.check("NvEncUnmapInputResource", unsafe {
			(self.api.unmap_input_resource)(self.raw, mapped)
		})
	}
}

impl Drop for Session {
	fn drop(&mut self) {
		Sessions::with(|sessions| {
			if self.role != Role::Opened {
				sessions.live -= 1;
			}
			if self.role == Role::Starter && sessions.live > 0 {
				sessions.parked = Some(Parked {
					raw: self.raw,
					api: self.api,
					_device: self.device.clone(),
				});
				return;
			}
			// SAFETY: nothing uses the session again.
			unsafe { (self.api.destroy_encoder)(self.raw) };
			if sessions.live == 0
				&& let Some(parked) = sessions.parked.take()
			{
				// SAFETY: its encoder is gone, and nothing uses the session again.
				unsafe { (parked.api.destroy_encoder)(parked.raw) };
			}
		});
	}
}
