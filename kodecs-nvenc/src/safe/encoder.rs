//! The [`Encoder`] is the main entrypoint for the Encoder API.
//!
//! The [`Encoder`] provides a slightly higher-level abstraction over the
//! encoder API. This module also defines builders for some of the parameter
//! structs used by the interface.

use crate::LoadError;
use std::{ffi::c_void, ptr, sync::Arc};

use cudarc::driver::CudaContext;

use super::{
	api::{self, EncodeAPI},
	result::{EncodeError, ErrorKind, StatusExt},
	session::Session,
};
use crate::sys::nvEncodeAPI::{
	GUID, NVENCAPI_VERSION, NV_ENC_BUFFER_FORMAT, NV_ENC_CONFIG, NV_ENC_CONFIG_VER, NV_ENC_DEVICE_TYPE,
	NV_ENC_INITIALIZE_PARAMS, NV_ENC_INITIALIZE_PARAMS_VER, NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS,
	NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER, NV_ENC_PRESET_CONFIG, NV_ENC_PRESET_CONFIG_VER, NV_ENC_TUNING_INFO,
};

/// Entrypoint for the Encoder API.
///
/// The general usage follows these steps:
/// 1. Initialize the encoder.
/// 2. Set up the desired encoding parameters.
/// 3. Allocate or register input and output buffers.
/// 4. Copy frames to input buffers, encode, and read out of output bitstream.
/// 5. Close the encoding session and clean up.
///
/// With this wrapper cleanup is performed automatically.
///
/// Once the configuration is completed, a session should be initialized with
/// [`Encoder::start_session`] to get a [`Session`].
/// This type has further function to create input and output buffers
/// and encode pictures.
///
/// See [NVIDIA Video Codec SDK - Video Encoder API Programming Guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html).
#[derive(Debug)]
pub struct Encoder {
	pub(crate) ptr: *mut c_void,
	pub(crate) api: &'static EncodeAPI,
	// Keeps the CUDA context alive until the encoder is destroyed.
	_ctx: Arc<CudaContext>,
}

/// The client must flush the encoder before freeing any resources.
/// Do this by sending an EOS encode frame.
/// (This is also done automatically when [`Session`] is dropped.).
///
/// Sending an EOS frame might still generate data, so if you care
/// about this you should send an EOS frame yourself.
///
/// The client must free all the input and output resources before
/// destroying the encoder.
impl Drop for Encoder {
	fn drop(&mut self) {
		let _ = unsafe { (self.api.destroy_encoder)(self.ptr) }.result(self);
	}
}

impl Encoder {
	/// Load and validate the NVIDIA encode driver API.
	///
	/// # Errors
	///
	/// Returns an error when the driver library or an entry point is missing,
	/// the driver is too old, or API initialization fails.
	pub fn load() -> Result<(), LoadError> {
		api::get().map(|_| ())
	}

	/// Create an [`Encoder`] with CUDA as the encode device.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#cuda).
	///
	/// # Errors
	///
	/// Returns an error if the NVENC library or a required entry point is
	/// unavailable, the NVIDIA driver is too old, or the encode device is
	/// unsupported or invalid.
	///
	/// # Examples
	///
	/// ```no_run
	/// # use cudarc::driver::CudaContext;
	/// # use kodecs_nvenc::Encoder;
	/// let cuda_ctx = CudaContext::new(0).unwrap();
	/// let encoder = Encoder::initialize_with_cuda(cuda_ctx).unwrap();
	/// ```
	pub fn initialize_with_cuda(cuda_ctx: Arc<CudaContext>) -> Result<Self, LoadError> {
		let api = api::get()?;
		let mut session_params = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
			version: NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER,
			deviceType: NV_ENC_DEVICE_TYPE::NV_ENC_DEVICE_TYPE_CUDA,
			apiVersion: NVENCAPI_VERSION,
			// Pass the CUDA Context as the device.
			// valid casting since CUcontext is a *mut
			device: cuda_ctx.cu_ctx().cast::<c_void>(),
			..Default::default()
		};
		let mut encoder = ptr::null_mut();
		let opened = unsafe { (api.open_encode_session_ex)(&mut session_params, &mut encoder) }.result_without_string();
		if let Err(mut error) = opened {
			// NVENC requires destroying whatever a failed open left behind.
			if !encoder.is_null() {
				if let Err(cleanup) = unsafe { (api.destroy_encoder)(encoder) }.result_without_string() {
					error = error.with_cleanup(cleanup);
				}
			}
			return Err(error.into());
		}

		Ok(Self {
			ptr: encoder,
			api,
			_ctx: cuda_ctx,
		})
	}

	/// Get the preset config struct from the given codec GUID, preset GUID,
	/// and tuning info.
	///
	/// You should use this function to generate a preset config for the
	/// encoder session if you want to modify the preset further.
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#selecting-encoder-preset-configuration)
	///
	/// # Errors
	///
	/// Could error if `encode_guid` or `preset_guid` is invalid,
	/// if `tuning_info` is set to
	/// [`NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_UNDEFINED`] or
	/// [`NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_COUNT`],
	/// or if we run out of memory.
	///
	/// # Examples
	///
	/// ```no_run
	/// # use cudarc::driver::CudaContext;
	/// # use kodecs_nvenc::{
	/// #     sys::nvEncodeAPI::{
	/// #         NV_ENC_CODEC_H264_GUID,
	/// #         NV_ENC_PRESET_P1_GUID,
	/// #         NV_ENC_TUNING_INFO,
	/// #     },
	/// #     Encoder,
	/// # };
	/// # let cuda_ctx = CudaContext::new(0).unwrap();
	/// let encoder = Encoder::initialize_with_cuda(cuda_ctx).unwrap();
	///
	/// // Create the preset config.
	/// let _preset_config = encoder
	///     .get_preset_config(
	///         NV_ENC_CODEC_H264_GUID,
	///         NV_ENC_PRESET_P1_GUID,
	///         NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
	///     )
	///     .unwrap();
	/// ```
	pub fn get_preset_config(
		&self,
		encode_guid: GUID,
		preset_guid: GUID,
		tuning_info: NV_ENC_TUNING_INFO,
	) -> Result<NV_ENC_PRESET_CONFIG, EncodeError> {
		let mut preset_config = NV_ENC_PRESET_CONFIG {
			version: NV_ENC_PRESET_CONFIG_VER,
			presetCfg: NV_ENC_CONFIG {
				version: NV_ENC_CONFIG_VER,
				..Default::default()
			},
			..Default::default()
		};
		unsafe {
			(self.api.get_encode_preset_config_ex)(self.ptr, encode_guid, preset_guid, tuning_info, &mut preset_config)
		}
		.result(self)?;
		Ok(preset_config)
	}

	/// Initialize an encoder session with the given configuration.
	///
	/// Refuses lookahead and B-frames, including those a preset selects when no config is given.
	///
	/// You must do this before you can encode a picture.
	/// You should use the [`EncoderInitParams`] builder
	/// via [`EncoderInitParams::new`].
	///
	/// See [NVIDIA docs](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html#initializing-the-hardware-encoder-session).
	///
	/// # Errors
	///
	/// Could error if the `initialize_params` are invalid
	/// or if we run out of memory.
	/// Lookahead (`enableLookahead` or `enableExtLookahead`) and B-frames
	/// (`frameIntervalP` greater than 1) return [`ErrorKind::InvalidParam`].
	///
	/// See [`Session::encode_picture`] for a complete encoding example.
	pub fn start_session(
		self,
		buffer_format: NV_ENC_BUFFER_FORMAT,
		mut initialize_params: EncoderInitParams,
	) -> Result<Session, EncodeError> {
		// Refuse before initialize. A held frame comes back as need-more-input,
		// and locking it fails, which no caller can recover from here.
		let reason = match initialize_params.config.as_deref() {
			Some(config) => held_output_reason(config),
			// No config: the driver applies the preset, so those are the settings.
			None => {
				let preset = self.get_preset_config(
					initialize_params.param.encodeGUID,
					initialize_params.param.presetGUID,
					initialize_params.param.tuningInfo,
				)?;
				held_output_reason(&preset.presetCfg)
			}
		};
		if let Some(reason) = reason {
			return Err(EncodeError::new(ErrorKind::InvalidParam, Some(reason.into())));
		}

		let mut config = initialize_params.config.take();
		initialize_params.param.encodeConfig = config.as_deref_mut().map_or(std::ptr::null_mut(), std::ptr::from_mut);
		let initialize_params = &mut initialize_params.param;
		let width = initialize_params.encodeWidth;
		let height = initialize_params.encodeHeight;
		unsafe { (self.api.initialize_encoder)(self.ptr, initialize_params) }.result(&self)?;

		// The box keeps its address when the session moves and remains owned for
		// reconfiguration, so `init.encodeConfig` never points into caller storage.
		let mut init = *initialize_params;
		init.encodeConfig = match config.as_mut() {
			Some(config) => std::ptr::from_mut::<NV_ENC_CONFIG>(&mut **config),
			None => std::ptr::null_mut(),
		};

		Ok(Session {
			encoder: std::rc::Rc::new(self),
			width,
			height,
			buffer_format,
			init,
			config,
			ended: false,
		})
	}
}

/// Why `config` would make NVENC hold output until a later submission.
fn held_output_reason(config: &NV_ENC_CONFIG) -> Option<&'static str> {
	if config.rcParams.enableLookahead() != 0 || config.rcParams.enableExtLookahead() != 0 {
		Some("lookahead holds frames, which this session cannot return")
	} else if config.frameIntervalP > 1 {
		Some("B-frames hold frames, which this session cannot return")
	} else {
		None
	}
}

/// A safe wrapper for [`NV_ENC_INITIALIZE_PARAMS`], which is the encoder
/// initialize parameter.
pub struct EncoderInitParams {
	param: NV_ENC_INITIALIZE_PARAMS,
	config: Option<Box<NV_ENC_CONFIG>>,
}

impl std::fmt::Debug for EncoderInitParams {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("EncoderInitParams")
			.field("width", &self.param.encodeWidth)
			.field("height", &self.param.encodeHeight)
			.field("has_config", &self.config.is_some())
			.finish_non_exhaustive()
	}
}

impl EncoderInitParams {
	/// Create a new builder for [`EncoderInitParams`], which is a wrapper for
	/// [`NV_ENC_INITIALIZE_PARAMS`].
	#[must_use]
	pub fn new(encode_guid: GUID, width: u32, height: u32) -> Self {
		let param = NV_ENC_INITIALIZE_PARAMS {
			version: NV_ENC_INITIALIZE_PARAMS_VER,
			encodeGUID: encode_guid,
			encodeWidth: width,
			encodeHeight: height,
			..Default::default()
		};
		Self { param, config: None }
	}

	/// Specifies the preset for encoding. If the preset GUID is set then
	/// the preset configuration will be applied before any other parameter.
	pub fn preset_guid(&mut self, preset_guid: GUID) -> &mut Self {
		self.param.presetGUID = preset_guid;
		self
	}

	/// Tuning Info of NVENC encoding(`tuning_info` is not applicable to H264
	/// and HEVC meonly mode).
	pub fn tuning_info(&mut self, tuning_info: NV_ENC_TUNING_INFO) -> &mut Self {
		self.param.tuningInfo = tuning_info;
		self
	}

	/// Specifies the advanced codec specific structure. If client has sent a
	/// valid codec config structure, it will override parameters set by the
	/// [`EncoderInitParams::preset_guid`].
	///
	/// The client can query the interface for codec-specific parameters
	/// using [`Encoder::get_preset_config`](super::encoder::Encoder::get_preset_config).
	/// It can then modify (if required) some of the codec config parameters and
	/// send down a custom config structure using this method. Even in this
	/// case the client is recommended to pass the same preset GUID it has
	/// used to get the config.
	///
	/// # Safety
	///
	/// Any pointers embedded in `encode_config` must remain valid until the
	/// encoder session is dropped. Prefer a config returned by
	/// [`Encoder::get_preset_config`], whose reserved pointers are null.
	pub unsafe fn encode_config(&mut self, encode_config: NV_ENC_CONFIG) -> &mut Self {
		self.config = Some(Box::new(encode_config));
		self
	}

	/// Specifies the framerate in frames per second as a fraction
	/// `numerator / denominator`.
	pub fn framerate(&mut self, numerator: u32, denominator: u32) -> &mut Self {
		self.param.frameRateNum = numerator;
		self.param.frameRateDen = denominator;
		self
	}

	/// Enable the Picture Type Decision to be taken by the
	/// `NvEncodeAPI` interface.
	pub fn enable_picture_type_decision(&mut self) -> &mut Self {
		self.param.enablePTD = 1;
		self
	}
}
