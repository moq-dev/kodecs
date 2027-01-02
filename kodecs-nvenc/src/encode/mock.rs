//! A scripted NVENC function table, so the encoder's driver calls run without an NVIDIA driver. It
//! panics, which aborts, when the encoder breaks a rule the real driver may not report.

use std::{
	cell::RefCell,
	collections::BTreeMap,
	ffi::{CStr, c_char, c_int, c_void},
	ptr,
};

use super::api::EncodeAPI;
use crate::sys::nvEncodeAPI::{
	GUID, NV_ENC_AV1_PROFILE_MAIN_GUID, NV_ENC_BFRAME_REF_MODE, NV_ENC_CAPS, NV_ENC_CAPS_PARAM, NV_ENC_CODEC_AV1_GUID,
	NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_CONFIG, NV_ENC_CREATE_BITSTREAM_BUFFER,
	NV_ENC_H264_PROFILE_BASELINE_GUID, NV_ENC_H264_PROFILE_HIGH_GUID, NV_ENC_H264_PROFILE_MAIN_GUID,
	NV_ENC_HEVC_PROFILE_MAIN_GUID, NV_ENC_INITIALIZE_PARAMS, NV_ENC_INPUT_PTR, NV_ENC_LOCK_BITSTREAM,
	NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_NUM_REF_FRAMES, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OUTPUT_PTR,
	NV_ENC_PIC_FLAGS, NV_ENC_PIC_PARAMS, NV_ENC_PIC_TYPE, NV_ENC_PRESET_CONFIG, NV_ENC_RECONFIGURE_PARAMS,
	NV_ENC_REGISTER_RESOURCE, NV_ENC_REGISTERED_PTR, NV_ENC_TUNING_INFO, NVENCSTATUS,
};

/// What the scripted driver answers, and what it saw.
pub(super) struct Driver {
	/// Driver calls in order, such as `"encode"`, `"eos"`, or `"destroy_output"`.
	pub(super) calls: Vec<&'static str>,
	/// The next calls to fail, by name.
	pub(super) fail: Vec<(&'static str, NVENCSTATUS)>,
	/// Another to fail, after this many of the same name succeed.
	pub(super) fail_after: Option<(usize, &'static str, NVENCSTATUS)>,
	/// Whether a failed open leaves a session behind.
	pub(super) partial_open: bool,
	/// The next successful resource call that loses its handle.
	pub(super) null_handle: Option<&'static str>,
	/// The next GUID list query whose returned count exceeds the caller's array.
	pub(super) bad_guid_count: Option<&'static str>,
	/// Supported codec GUIDs returned by `NvEncGetEncodeGUIDs`.
	pub(super) encode_guids: Vec<GUID>,
	/// Supported profile GUIDs per codec returned by `NvEncGetEncodeProfileGUIDs`.
	pub(super) profile_guids: Vec<(GUID, Vec<GUID>)>,
	/// What capability queries return, 0 unless listed.
	pub(super) caps: Vec<(NV_ENC_CAPS, c_int)>,
	/// The codecs those queries named.
	pub(super) queried: Vec<GUID>,
	/// The session's parameters and settings, as opened and as each reconfigure changed them.
	pub(super) settings: Vec<(NV_ENC_INITIALIZE_PARAMS, NV_ENC_CONFIG)>,
	/// The codec GUID each live initialized session encodes.
	sessions: BTreeMap<usize, GUID>,
	/// The address, width, height, and pitch of each registered input, and whether it is mapped.
	pub(super) inputs: BTreeMap<usize, (Registered, bool)>,
	/// The flags of each picture.
	pub(super) flags: Vec<u32>,
	/// What an output lock returns: the bytes, none for a null address, and the picture type.
	pub(super) picture: (Option<Vec<u8>>, NV_ENC_PIC_TYPE),
	/// Whether an output lock returns what was encoded into that output instead: the picture's place
	/// in `flags`, as an IDR picture if one was forced.
	pub(super) echo: bool,
	/// Unread outputs and whether each is locked.
	pub(super) outputs: BTreeMap<usize, bool>,
	/// The place in `flags` of the last picture encoded into each output.
	encoded: BTreeMap<usize, usize>,
	/// The sessions destroyed, in order.
	pub(super) destroyed: Vec<usize>,
	handles: usize,
}

/// An input's address, width, height, and pitch.
pub(super) type Registered = (u64, u32, u32, u32);

impl Default for Driver {
	fn default() -> Self {
		Self {
			calls: Vec::new(),
			fail: Vec::new(),
			fail_after: None,
			partial_open: false,
			null_handle: None,
			bad_guid_count: None,
			encode_guids: vec![NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_CODEC_AV1_GUID],
			profile_guids: vec![
				(
					NV_ENC_CODEC_H264_GUID,
					vec![
						NV_ENC_H264_PROFILE_BASELINE_GUID,
						NV_ENC_H264_PROFILE_MAIN_GUID,
						NV_ENC_H264_PROFILE_HIGH_GUID,
					],
				),
				(NV_ENC_CODEC_HEVC_GUID, vec![NV_ENC_HEVC_PROFILE_MAIN_GUID]),
				(NV_ENC_CODEC_AV1_GUID, vec![NV_ENC_AV1_PROFILE_MAIN_GUID]),
			],
			caps: Vec::new(),
			queried: Vec::new(),
			settings: Vec::new(),
			sessions: BTreeMap::new(),
			inputs: BTreeMap::new(),
			flags: Vec::new(),
			picture: (Some(vec![1, 2, 3]), NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P),
			echo: false,
			outputs: BTreeMap::new(),
			encoded: BTreeMap::new(),
			destroyed: Vec::new(),
			handles: 0,
		}
	}
}

thread_local! {
	static DRIVER: RefCell<Driver> = RefCell::default();
}

/// Read or script the current thread's driver.
pub(super) fn driver<R>(f: impl FnOnce(&mut Driver) -> R) -> R {
	DRIVER.with_borrow_mut(f)
}

/// Take the calls made since the last time.
pub(super) fn calls() -> Vec<&'static str> {
	driver(|driver| std::mem::take(&mut driver.calls))
}

impl Driver {
	/// Forget the script and what this saw, but not what the encoders still open hold.
	pub(super) fn reset(&mut self) {
		*self = Self {
			sessions: std::mem::take(&mut self.sessions),
			inputs: std::mem::take(&mut self.inputs),
			outputs: std::mem::take(&mut self.outputs),
			handles: self.handles,
			..Self::default()
		};
	}

	/// Record a call, and answer it.
	fn call(&mut self, name: &'static str) -> NVENCSTATUS {
		self.calls.push(name);
		if let Some((left, call, status)) = self.fail_after.take_if(|(_, call, _)| *call == name) {
			if left == 0 {
				return status;
			}
			self.fail_after = Some((left - 1, call, status));
		}
		match self.fail.iter().position(|(call, _)| *call == name) {
			Some(index) => self.fail.remove(index).1,
			None => NVENCSTATUS::NV_ENC_SUCCESS,
		}
	}

	/// Whether every input was unregistered and every output read.
	pub(super) fn is_idle(&self) -> bool {
		self.inputs.is_empty() && self.outputs.is_empty()
	}

	/// A handle unlike any other, which nothing dereferences.
	fn handle(&mut self) -> *mut c_void {
		self.handles += 1;
		ptr::without_provenance_mut(self.handles)
	}
}

const OK: NVENCSTATUS = NVENCSTATUS::NV_ENC_SUCCESS;

unsafe extern "C" fn open(_: *mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, session: *mut *mut c_void) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("open");
		if status == OK || driver.partial_open {
			// SAFETY: the encoder passes a valid pointer.
			unsafe { *session = driver.handle() };
		}
		status
	})
}

unsafe extern "C" fn initialize(session: *mut c_void, params: *mut NV_ENC_INITIALIZE_PARAMS) -> NVENCSTATUS {
	// SAFETY: the encoder passes valid parameters pointing at live settings.
	let settings = unsafe { (*params, *(*params).encodeConfig) };
	driver(|driver| {
		driver.settings.push(settings);
		let status = driver.call("initialize");
		if status == OK {
			driver.sessions.insert(session.addr(), settings.0.encodeGUID);
		}
		status
	})
}

unsafe extern "C" fn reconfigure(_: *mut c_void, params: *mut NV_ENC_RECONFIGURE_PARAMS) -> NVENCSTATUS {
	// SAFETY: the encoder passes valid parameters pointing at live settings.
	let (params, settings) = unsafe { (&*params, *(*params).reInitEncodeParams.encodeConfig) };
	assert_eq!((params.resetEncoder(), params.forceIDR()), (0, 0));
	driver(|driver| {
		driver.settings.push((params.reInitEncodeParams, settings));
		driver.call("reconfigure")
	})
}

unsafe extern "C" fn destroy_encoder(session: *mut c_void) -> NVENCSTATUS {
	driver(|driver| {
		driver.sessions.remove(&session.addr());
		driver.destroyed.push(session.addr());
		driver.call("destroy_encoder")
	})
}

unsafe extern "C" fn guid_count(_: *mut c_void, count: *mut u32) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("guid_count");
		if status == OK {
			// SAFETY: the encoder passes a valid pointer.
			unsafe { *count = driver.encode_guids.len() as u32 };
		}
		status
	})
}

unsafe extern "C" fn guids(_: *mut c_void, out: *mut GUID, size: u32, count: *mut u32) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("guids");
		if status == OK {
			assert!(!out.is_null() || size == 0, "null GUID output buffer");
			let copied = driver.encode_guids.len().min(size as usize);
			// SAFETY: the encoder passes a buffer of at least `size` GUIDs and a valid `count`.
			unsafe {
				ptr::copy_nonoverlapping(driver.encode_guids.as_ptr(), out, copied);
				*count = if driver.bad_guid_count == Some("guids") {
					driver.bad_guid_count = None;
					size.saturating_add(1)
				} else {
					copied as u32
				};
			}
		}
		status
	})
}

unsafe extern "C" fn profile_count(_: *mut c_void, codec: GUID, count: *mut u32) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("profile_count");
		if status == OK {
			let profiles = driver
				.profile_guids
				.iter()
				.find(|(known, _)| *known == codec)
				.map_or(0, |(_, profiles)| profiles.len() as u32);
			// SAFETY: the encoder passes a valid pointer.
			unsafe { *count = profiles };
		}
		status
	})
}

unsafe extern "C" fn profiles(_: *mut c_void, codec: GUID, out: *mut GUID, size: u32, count: *mut u32) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("profiles");
		if status == OK {
			assert!(!out.is_null() || size == 0, "null profile GUID output buffer");
			let list = driver
				.profile_guids
				.iter()
				.find(|(known, _)| *known == codec)
				.map_or(&[][..], |(_, profiles)| profiles.as_slice());
			let copied = list.len().min(size as usize);
			// SAFETY: the encoder passes a buffer of at least `size` GUIDs and a valid `count`.
			unsafe {
				ptr::copy_nonoverlapping(list.as_ptr(), out, copied);
				*count = if driver.bad_guid_count == Some("profiles") {
					driver.bad_guid_count = None;
					size.saturating_add(1)
				} else {
					copied as u32
				};
			}
		}
		status
	})
}

unsafe extern "C" fn caps(
	_: *mut c_void,
	codec: GUID,
	params: *mut NV_ENC_CAPS_PARAM,
	value: *mut c_int,
) -> NVENCSTATUS {
	driver(|driver| {
		driver.queried.push(codec);
		// SAFETY: the encoder passes valid pointers.
		unsafe {
			let cap = (*params).capsToQuery;
			*value = driver
				.caps
				.iter()
				.find(|(known, _)| *known == cap)
				.map_or(0, |(_, value)| *value);
		}
		driver.call("caps")
	})
}

/// A preset that holds pictures, as NVIDIA's high-quality ones do.
unsafe extern "C" fn preset(
	_: *mut c_void,
	codec: GUID,
	_: GUID,
	_: NV_ENC_TUNING_INFO,
	params: *mut NV_ENC_PRESET_CONFIG,
) -> NVENCSTATUS {
	// SAFETY: the encoder passes valid parameters.
	let config = unsafe { &mut (*params).presetCfg };
	config.frameIntervalP = 3;
	config.rcParams.set_enableLookahead(1);
	config.rcParams.set_enableExtLookahead(1);
	if codec == NV_ENC_CODEC_AV1_GUID {
		// SAFETY: presetCfg is initialized for AV1.
		let av1 = unsafe { &mut config.encodeCodecConfig.av1Config };
		av1.level = 0;
		av1.tier = 1;
		av1.set_outputAnnexBFormat(1);
		av1.set_disableSeqHdr(1);
		av1.set_repeatSeqHdr(0);
		av1.set_enableIntraRefresh(1);
		av1.intraRefreshPeriod = 10;
		av1.intraRefreshCnt = 3;
		av1.set_chromaFormatIDC(0);
		av1.set_inputPixelBitDepthMinus8(2);
		av1.set_pixelBitDepthMinus8(2);
		av1.set_enableCustomTileConfig(1);
		av1.set_enableFilmGrainParams(1);
		av1.numTileColumns = 4;
		av1.numTileRows = 4;
		av1.useBFramesAsRef = NV_ENC_BFRAME_REF_MODE::NV_ENC_BFRAME_REF_MODE_EACH;
		av1.numBwdRefs = NV_ENC_NUM_REF_FRAMES::NV_ENC_NUM_REF_FRAMES_3;
	}
	driver(|driver| driver.call("preset"))
}

unsafe extern "C" fn create_output(_: *mut c_void, params: *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> NVENCSTATUS {
	driver(|driver| {
		// SAFETY: the encoder passes valid parameters.
		unsafe { (*params).bitstreamBuffer = driver.handle() };
		driver.call("create_output")
	})
}

unsafe extern "C" fn destroy_output(_: *mut c_void, _: NV_ENC_OUTPUT_PTR) -> NVENCSTATUS {
	driver(|driver| driver.call("destroy_output"))
}

unsafe extern "C" fn lock_output(_: *mut c_void, params: *mut NV_ENC_LOCK_BITSTREAM) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("lock");
		if status != OK {
			return status;
		}
		// SAFETY: the encoder passes valid parameters.
		let params = unsafe { &mut *params };
		assert_eq!(
			params.doNotWait(),
			0,
			"only a blocking lock guarantees a complete picture"
		);
		let locked = driver
			.outputs
			.get_mut(&params.outputBitstream.addr())
			.expect("locked an output without a picture");
		assert!(!std::mem::replace(locked, true), "locked an output twice");
		if driver.echo {
			let place = driver.encoded[&params.outputBitstream.addr()];
			let picture_type = match driver.flags[place] & NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR.0 {
				0 => NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_P,
				_ => NV_ENC_PIC_TYPE::NV_ENC_PIC_TYPE_IDR,
			};
			driver.picture = (Some(vec![place as u8]), picture_type);
		}
		let (data, picture_type) = &mut driver.picture;
		params.pictureType = *picture_type;
		(params.bitstreamBufferPtr, params.bitstreamSizeInBytes) = match data {
			Some(data) if data.is_empty() => (ptr::null_mut(), 0),
			Some(data) => (data.as_mut_ptr().cast(), data.len() as u32),
			None => (ptr::null_mut(), 3),
		};
		OK
	})
}

unsafe extern "C" fn unlock_output(_: *mut c_void, output: NV_ENC_OUTPUT_PTR) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("unlock");
		if status == OK {
			assert_eq!(
				driver.outputs.remove(&output.addr()),
				Some(true),
				"unlocked an output without a lock"
			);
		}
		status
	})
}

unsafe extern "C" fn register(_: *mut c_void, params: *mut NV_ENC_REGISTER_RESOURCE) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("register");
		if status == OK {
			// SAFETY: the encoder passes valid parameters.
			let params = unsafe { &mut *params };
			let address = params.resourceToRegister.addr() as u64;
			params.registeredResource = driver.handle();
			driver.inputs.insert(
				params.registeredResource.addr(),
				((address, params.width, params.height, params.pitch), false),
			);
			if driver.null_handle == Some("register") {
				params.registeredResource = ptr::null_mut();
				driver.null_handle = None;
			}
		}
		status
	})
}

unsafe extern "C" fn unregister(_: *mut c_void, registered: NV_ENC_REGISTERED_PTR) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("unregister");
		if status == OK {
			let input = driver.inputs.remove(&registered.addr());
			assert!(matches!(input, Some((_, false))), "unregistered {input:?}");
		}
		status
	})
}

/// Maps an input to its own registration's handle.
unsafe extern "C" fn map(_: *mut c_void, params: *mut NV_ENC_MAP_INPUT_RESOURCE) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("map");
		if status == OK {
			// SAFETY: the encoder passes valid parameters.
			let params = unsafe { &mut *params };
			let input = driver.inputs.get_mut(&params.registeredResource.addr());
			let (_, mapped) = input.expect("mapped an input that is not registered");
			assert!(!std::mem::replace(mapped, true), "mapped an input twice");
			if driver.null_handle == Some("map") {
				driver.null_handle = None;
			} else {
				params.mappedResource = params.registeredResource;
			}
		}
		status
	})
}

unsafe extern "C" fn unmap(_: *mut c_void, mapped: NV_ENC_INPUT_PTR) -> NVENCSTATUS {
	driver(|driver| {
		let status = driver.call("unmap");
		if status == OK {
			driver
				.inputs
				.get_mut(&mapped.addr())
				.expect("unmapped an unknown input")
				.1 = false;
		}
		status
	})
}

unsafe extern "C" fn encode(session: *mut c_void, params: *mut NV_ENC_PIC_PARAMS) -> NVENCSTATUS {
	// SAFETY: the encoder passes valid parameters.
	let params = unsafe { &*params };
	driver(|driver| {
		if params.encodePicFlags & NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_EOS.0 != 0 {
			return driver.call("eos");
		}
		if driver.sessions.get(&session.addr()) == Some(&NV_ENC_CODEC_AV1_GUID) {
			// SAFETY: AV1 sessions use the `av1PicParams` union arm, initialized to zero.
			let av1 = unsafe { params.codecPicParams.av1PicParams };
			assert_eq!(
				av1.forceIntraRefreshWithFrameCnt, 0,
				"forced keyframes must use NV_ENC_PIC_FLAG_FORCEIDR, never intra refresh"
			);
			assert_eq!(av1.tileConfigUpdate(), 0);
			assert_eq!(av1.enableCustomTileConfig(), 0);
			assert_eq!(av1.filmGrainParamsUpdate(), 0);
			assert_eq!(av1.obuPayloadArrayCnt, 0);
		}
		let ((_, _, _, pitch), mapped) = driver.inputs[&params.inputBuffer.addr()];
		assert!(mapped, "encoded an input that is not mapped");
		assert_eq!(params.inputPitch, pitch);
		driver.flags.push(params.encodePicFlags);
		let status = driver.call("encode");
		if status == OK {
			let unread = driver.outputs.insert(params.outputBitstream.addr(), false);
			assert!(unread.is_none(), "encoded into an output that was not read");
			driver
				.encoded
				.insert(params.outputBitstream.addr(), driver.flags.len() - 1);
		}
		status
	})
}

pub(super) const MESSAGE: &CStr = c"the driver's reason";

unsafe extern "C" fn last_error(_: *mut c_void) -> *const c_char {
	MESSAGE.as_ptr()
}

pub(super) static API: EncodeAPI = EncodeAPI {
	open_encode_session_ex: open,
	initialize_encoder: initialize,
	reconfigure_encoder: reconfigure,
	destroy_encoder,
	get_encode_guid_count: guid_count,
	get_encode_guids: guids,
	get_encode_profile_guid_count: profile_count,
	get_encode_profile_guids: profiles,
	get_encode_caps: caps,
	get_encode_preset_config_ex: preset,
	create_bitstream_buffer: create_output,
	destroy_bitstream_buffer: destroy_output,
	lock_bitstream: lock_output,
	unlock_bitstream: unlock_output,
	map_input_resource: map,
	unmap_input_resource: unmap,
	register_resource: register,
	unregister_resource: unregister,
	encode_picture: encode,
	get_last_error_string: last_error,
};
