//! Fallible loading for the private NVENC function table.

use core::ffi::c_void;
use std::{mem::transmute, sync::OnceLock};

use super::result::StatusExt;
use crate::sys::nvEncodeAPI::{
	GUID, NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION, NVENCSTATUS, NV_ENCODE_API_FUNCTION_LIST,
	NV_ENCODE_API_FUNCTION_LIST_VER, NV_ENC_CREATE_BITSTREAM_BUFFER, NV_ENC_CREATE_INPUT_BUFFER,
	NV_ENC_INITIALIZE_PARAMS, NV_ENC_INPUT_PTR, NV_ENC_LOCK_BITSTREAM, NV_ENC_LOCK_INPUT_BUFFER,
	NV_ENC_MAP_INPUT_RESOURCE, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, NV_ENC_OUTPUT_PTR, NV_ENC_PIC_PARAMS,
	NV_ENC_PRESET_CONFIG, NV_ENC_RECONFIGURE_PARAMS, NV_ENC_REGISTERED_PTR, NV_ENC_REGISTER_RESOURCE,
	NV_ENC_TUNING_INFO,
};
use crate::{loader, LoadError};

#[cfg(target_os = "linux")]
const CANDIDATES: &[&str] = &["libnvidia-encode.so.1", "libnvidia-encode.so"];
#[cfg(not(target_os = "linux"))]
const CANDIDATES: &[&str] = &[];

// Runtime entry points return integers so every status bit pattern is valid.
type GetEncodePresetConfigEx<R = u32> =
	unsafe extern "C" fn(*mut c_void, GUID, GUID, NV_ENC_TUNING_INFO, *mut NV_ENC_PRESET_CONFIG) -> R;
type InitializeEncoder<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_INITIALIZE_PARAMS) -> R;
type CreateInputBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_INPUT_BUFFER) -> R;
type DestroyInputBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> R;
type CreateBitstreamBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_CREATE_BITSTREAM_BUFFER) -> R;
type DestroyBitstreamBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> R;
type EncodePicture<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_PIC_PARAMS) -> R;
type LockBitstream<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_BITSTREAM) -> R;
type UnlockBitstream<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_OUTPUT_PTR) -> R;
type LockInputBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_LOCK_INPUT_BUFFER) -> R;
type UnlockInputBuffer<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> R;
type MapInputResource<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_MAP_INPUT_RESOURCE) -> R;
type UnmapInputResource<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_INPUT_PTR) -> R;
type DestroyEncoder<R = u32> = unsafe extern "C" fn(encoder: *mut c_void) -> R;
type OpenEncodeSessionEx<R = u32> =
	unsafe extern "C" fn(*mut NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, *mut *mut c_void) -> R;
type RegisterResource<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_REGISTER_RESOURCE) -> R;
type UnregisterResource<R = u32> = unsafe extern "C" fn(*mut c_void, NV_ENC_REGISTERED_PTR) -> R;
type ReconfigureEncoder<R = u32> = unsafe extern "C" fn(*mut c_void, *mut NV_ENC_RECONFIGURE_PARAMS) -> R;
type GetLastErrorString = unsafe extern "C" fn(encoder: *mut c_void) -> *const ::core::ffi::c_char;
type GetMaxVersion = unsafe extern "C" fn(*mut u32) -> u32;
type CreateInstance = unsafe extern "C" fn(*mut NV_ENCODE_API_FUNCTION_LIST) -> u32;

/// The private `NvEncodeAPI` function table.
#[derive(Debug, Clone)]
pub(crate) struct EncodeAPI {
	#[doc(alias = "NvEncOpenEncodeSessionEx")]
	pub open_encode_session_ex: OpenEncodeSessionEx,
	#[doc(alias = "NvEncInitializeEncoder")]
	pub initialize_encoder: InitializeEncoder,
	#[doc(alias = "NvEncReconfigureEncoder")]
	pub reconfigure_encoder: ReconfigureEncoder,
	#[doc(alias = "NvEncDestroyEncoder")]
	pub destroy_encoder: DestroyEncoder,
	#[doc(alias = "NvEncGetEncodePresetConfigEx")]
	pub get_encode_preset_config_ex: GetEncodePresetConfigEx,
	#[doc(alias = "NvEncCreateInputBuffer")]
	pub create_input_buffer: CreateInputBuffer,
	#[doc(alias = "NvEncDestroyInputBuffer")]
	pub destroy_input_buffer: DestroyInputBuffer,
	#[doc(alias = "NvLockInputBuffer")]
	pub lock_input_buffer: LockInputBuffer,
	#[doc(alias = "NvUnlockInputBuffer")]
	pub unlock_input_buffer: UnlockInputBuffer,
	#[doc(alias = "NvEncCreateBitstreamBuffer")]
	pub create_bitstream_buffer: CreateBitstreamBuffer,
	#[doc(alias = "NvEncDestroyBitstreamBuffer")]
	pub destroy_bitstream_buffer: DestroyBitstreamBuffer,
	#[doc(alias = "NvEncLockBitstream")]
	pub lock_bitstream: LockBitstream,
	#[doc(alias = "NvEncUnlockBitstream")]
	pub unlock_bitstream: UnlockBitstream,
	#[doc(alias = "NvEncMapInputResource")]
	pub map_input_resource: MapInputResource,
	#[doc(alias = "NvEncUnmapInputResource")]
	pub unmap_input_resource: UnmapInputResource,
	#[doc(alias = "NvEncRegisterResource")]
	pub register_resource: RegisterResource,
	#[doc(alias = "NvEncUnregisterResource")]
	pub unregister_resource: UnregisterResource,
	#[doc(alias = "NvEncEncodePicture")]
	pub encode_picture: EncodePicture,
	#[doc(alias = "NvEncGetLastErrorString")]
	pub get_last_error_string: GetLastErrorString,
}

pub(crate) fn get() -> Result<&'static EncodeAPI, LoadError> {
	static API: OnceLock<Result<EncodeAPI, LoadError>> = OnceLock::new();
	API.get_or_init(EncodeAPI::load).as_ref().map_err(Clone::clone)
}

impl EncodeAPI {
	fn load() -> Result<Self, LoadError> {
		// SAFETY: these NVIDIA driver symbols match the SDK bootstrap signatures.
		let (get_max_version, create_instance) = unsafe {
			let library = loader::open(CANDIDATES)?;
			(
				loader::symbol::<GetMaxVersion>(library, "NvEncodeAPIGetMaxSupportedVersion")?,
				loader::symbol::<CreateInstance>(library, "NvEncodeAPICreateInstance")?,
			)
		};
		let mut version = 0;
		unsafe { get_max_version(&mut version) }.result_without_string()?;
		let supported = (version >> 4, version & 0b1111);
		let required = (NVENCAPI_MAJOR_VERSION, NVENCAPI_MINOR_VERSION);
		if supported < required {
			return Err(LoadError::UnsupportedVersion {
				required_major: required.0,
				required_minor: required.1,
				supported_major: supported.0,
				supported_minor: supported.1,
			});
		}

		let mut function_list = NV_ENCODE_API_FUNCTION_LIST {
			version: NV_ENCODE_API_FUNCTION_LIST_VER,
			..Default::default()
		};
		unsafe { create_instance(&mut function_list) }.result_without_string()?;

		macro_rules! required {
			($field:ident) => {
				function_list.$field.ok_or_else(|| LoadError::Symbol {
					name: stringify!($field),
					reason: "driver returned an incomplete function table".to_owned(),
				})?
			};
		}

		macro_rules! required_status {
			($field:ident, $ty:ident) => {{
				// SAFETY: the signatures differ only in their return type.
				// The C status enum uses the same ABI as u32.
				unsafe { transmute::<$ty<NVENCSTATUS>, $ty>(required!($field)) }
			}};
		}

		Ok(Self {
			open_encode_session_ex: required_status!(nvEncOpenEncodeSessionEx, OpenEncodeSessionEx),
			initialize_encoder: required_status!(nvEncInitializeEncoder, InitializeEncoder),
			reconfigure_encoder: required_status!(nvEncReconfigureEncoder, ReconfigureEncoder),
			destroy_encoder: required_status!(nvEncDestroyEncoder, DestroyEncoder),

			get_encode_preset_config_ex: required_status!(nvEncGetEncodePresetConfigEx, GetEncodePresetConfigEx),
			create_input_buffer: required_status!(nvEncCreateInputBuffer, CreateInputBuffer),
			destroy_input_buffer: required_status!(nvEncDestroyInputBuffer, DestroyInputBuffer),
			lock_input_buffer: required_status!(nvEncLockInputBuffer, LockInputBuffer),
			unlock_input_buffer: required_status!(nvEncUnlockInputBuffer, UnlockInputBuffer),
			create_bitstream_buffer: required_status!(nvEncCreateBitstreamBuffer, CreateBitstreamBuffer),
			destroy_bitstream_buffer: required_status!(nvEncDestroyBitstreamBuffer, DestroyBitstreamBuffer),
			lock_bitstream: required_status!(nvEncLockBitstream, LockBitstream),
			unlock_bitstream: required_status!(nvEncUnlockBitstream, UnlockBitstream),
			map_input_resource: required_status!(nvEncMapInputResource, MapInputResource),
			unmap_input_resource: required_status!(nvEncUnmapInputResource, UnmapInputResource),
			register_resource: required_status!(nvEncRegisterResource, RegisterResource),
			unregister_resource: required_status!(nvEncUnregisterResource, UnregisterResource),
			encode_picture: required_status!(nvEncEncodePicture, EncodePicture),
			get_last_error_string: required!(nvEncGetLastErrorString),
		})
	}
}
