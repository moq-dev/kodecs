//! OpenH264 2.7.0, from codec_api.h, codec_app_def.h and codec_def.h.

/*
 *     Copyright (c)  2013, Cisco Systems
 *     All rights reserved.
 *
 *     Redistribution and use in source and binary forms, with or without
 *     modification, are permitted provided that the following conditions
 *     are met:
 *
 *        * Redistributions of source code must retain the above copyright
 *          notice, this list of conditions and the following disclaimer.
 *
 *        * Redistributions in binary form must reproduce the above copyright
 *          notice, this list of conditions and the following disclaimer in
 *          the documentation and/or other materials provided with the
 *          distribution.
 *
 *     THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
 *     "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
 *     LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS
 *     FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE
 *     COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT,
 *     INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING,
 *     BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
 *     LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
 *     CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
 *     LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN
 *     ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
 *     POSSIBILITY OF SUCH DAMAGE.
 *
 */

#![allow(non_snake_case, non_upper_case_globals, reason = "match OpenH264's C headers")]

use std::ffi::{OsStr, c_char, c_int, c_long, c_void};

use libloading::Library;

pub struct Api {
	_library: Library,
	pub WelsGetCodecVersion: unsafe extern "C" fn() -> OpenH264Version,
	pub WelsCreateDecoder: unsafe extern "C" fn(*mut *mut ISVCDecoder) -> c_long,
	pub WelsDestroyDecoder: unsafe extern "C" fn(*mut ISVCDecoder),
	pub WelsCreateSVCEncoder: unsafe extern "C" fn(*mut *mut ISVCEncoder) -> c_int,
	pub WelsDestroySVCEncoder: unsafe extern "C" fn(*mut ISVCEncoder),
}

impl Api {
	/// SAFETY: path must name the reference shell's OpenH264 library.
	pub unsafe fn new(path: &OsStr) -> Result<Self, libloading::Error> {
		// SAFETY: signatures match codec_api.h. Keep the library loaded as long as the pointers.
		unsafe {
			let library = Library::new(path)?;
			Ok(Self {
				WelsGetCodecVersion: *library.get(c"WelsGetCodecVersion")?,
				WelsCreateDecoder: *library.get(c"WelsCreateDecoder")?,
				WelsDestroyDecoder: *library.get(c"WelsDestroyDecoder")?,
				WelsCreateSVCEncoder: *library.get(c"WelsCreateSVCEncoder")?,
				WelsDestroySVCEncoder: *library.get(c"WelsDestroySVCEncoder")?,
				_library: library,
			})
		}
	}
}

pub const WELS_LOG_QUIET: c_int = 0;
pub const DECODER_OPTION_TRACE_LEVEL: c_int = 9;
pub const DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER: c_int = 18;
pub const VIDEO_BITSTREAM_DEFAULT: c_int = 1;
pub const ENCODER_OPTION_TRACE_LEVEL: c_int = 25;
pub const CAMERA_VIDEO_REAL_TIME: c_int = 0;
pub const CONSTANT_ID: c_int = 0;
pub const RC_BITRATE_MODE: c_int = 1;
pub const RC_OFF_MODE: c_int = -1;
pub const SM_SINGLE_SLICE: c_int = 0;
pub const SM_FIXEDSLCNUM_SLICE: c_int = 1;
pub const videoFormatI420: c_int = 23;
pub const videoFrameTypeInvalid: c_int = 0;
pub const videoFrameTypeSkip: c_int = 4;

pub type ISVCDecoder = *const ISVCDecoderVtbl;
pub type ISVCEncoder = *const ISVCEncoderVtbl;

// Unused methods occupy one pointer slot each.
#[repr(C)]
pub struct ISVCDecoderVtbl {
	pub Initialize: unsafe extern "C" fn(*mut ISVCDecoder, *const SDecodingParam) -> c_long,
	pub Uninitialize: unsafe extern "C" fn(*mut ISVCDecoder) -> c_long,
	DecodeFrame: *const c_void,
	pub DecodeFrameNoDelay:
		unsafe extern "C" fn(*mut ISVCDecoder, *const u8, c_int, *mut *mut u8, *mut SBufferInfo) -> c_int,
	DecodeFrame2: *const c_void,
	pub FlushFrame: unsafe extern "C" fn(*mut ISVCDecoder, *mut *mut u8, *mut SBufferInfo) -> c_int,
	DecodeParser: *const c_void,
	DecodeFrameEx: *const c_void,
	pub SetOption: unsafe extern "C" fn(*mut ISVCDecoder, c_int, *mut c_void) -> c_long,
	pub GetOption: unsafe extern "C" fn(*mut ISVCDecoder, c_int, *mut c_void) -> c_long,
}

#[repr(C)]
pub struct ISVCEncoderVtbl {
	Initialize: *const c_void,
	pub InitializeExt: unsafe extern "C" fn(*mut ISVCEncoder, *const SEncParamExt) -> c_int,
	pub GetDefaultParams: unsafe extern "C" fn(*mut ISVCEncoder, *mut SEncParamExt) -> c_int,
	pub Uninitialize: unsafe extern "C" fn(*mut ISVCEncoder) -> c_int,
	pub EncodeFrame: unsafe extern "C" fn(*mut ISVCEncoder, *const SSourcePicture, *mut SFrameBSInfo) -> c_int,
	EncodeParameterSets: *const c_void,
	// WelsCreateSVCEncoder returns the C++ object. Its virtual method takes a layer id
	// after bIDR, omitted from the C vtable declaration in codec_api.h.
	pub ForceIntraFrame: unsafe extern "C" fn(*mut ISVCEncoder, bool, c_int) -> c_int,
	pub SetOption: unsafe extern "C" fn(*mut ISVCEncoder, c_int, *mut c_void) -> c_int,
	GetOption: *const c_void,
}

#[repr(C)]
pub struct OpenH264Version {
	pub uMajor: u32,
	pub uMinor: u32,
	pub uRevision: u32,
	pub uReserved: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct SDecodingParam {
	pub pFileNameRestructed: *mut c_char,
	pub uiCpuLoad: u32,
	pub uiTargetDqLayer: u8,
	pub eEcActiveIdc: c_int,
	pub bParseOnly: bool,
	pub sVideoProperty: SVideoProperty,
}

#[repr(C)]
#[derive(Default)]
pub struct SVideoProperty {
	pub size: u32,
	pub eVideoBsType: c_int,
}

#[repr(C)]
#[derive(Default)]
pub struct SBufferInfo {
	pub iBufferStatus: c_int,
	pub uiInBsTimeStamp: u64,
	pub uiOutYuvTimeStamp: u64,
	// The UsrData union has just one member, sSystemBuffer.
	pub UsrData: SSysMEMBuffer,
	pub pDst: [*mut u8; 3],
}

#[repr(C)]
#[derive(Default)]
pub struct SSysMEMBuffer {
	pub iWidth: c_int,
	pub iHeight: c_int,
	pub iFormat: c_int,
	pub iStride: [c_int; 2],
}

#[repr(C)]
pub struct SEncParamExt {
	pub iUsageType: c_int,
	pub iPicWidth: c_int,
	pub iPicHeight: c_int,
	pub iTargetBitrate: c_int,
	pub iRCMode: c_int,
	pub fMaxFrameRate: f32,
	pub iTemporalLayerNum: c_int,
	pub iSpatialLayerNum: c_int,
	pub sSpatialLayers: [SSpatialLayerConfig; 4],
	pub iComplexityMode: c_int,
	pub uiIntraPeriod: u32,
	pub iNumRefFrame: c_int,
	pub eSpsPpsIdStrategy: c_int,
	pub bPrefixNalAddingCtrl: bool,
	pub bEnableSSEI: bool,
	pub bSimulcastAVC: bool,
	pub iPaddingFlag: c_int,
	pub iEntropyCodingModeFlag: c_int,
	pub bEnableFrameSkip: bool,
	pub iMaxBitrate: c_int,
	pub iMaxQp: c_int,
	pub iMinQp: c_int,
	pub uiMaxNalSize: u32,
	pub bEnableLongTermReference: bool,
	pub iLTRRefNum: c_int,
	pub iLtrMarkPeriod: u32,
	pub iMultipleThreadIdc: u16,
	pub bUseLoadBalancing: bool,
	pub iLoopFilterDisableIdc: c_int,
	pub iLoopFilterAlphaC0Offset: c_int,
	pub iLoopFilterBetaOffset: c_int,
	pub bEnableDenoise: bool,
	pub bEnableBackgroundDetection: bool,
	pub bEnableAdaptiveQuant: bool,
	pub bEnableFrameCroppingFlag: bool,
	pub bEnableSceneChangeDetect: bool,
	pub bIsLosslessLink: bool,
	pub bFixRCOverShoot: bool,
	pub iIdrBitrateRatio: c_int,
	pub bPsnrY: bool,
	pub bPsnrU: bool,
	pub bPsnrV: bool,
}

impl Default for SEncParamExt {
	fn default() -> Self {
		// SAFETY: all fields are numbers, booleans or raw pointers, each valid at zero.
		unsafe { std::mem::zeroed() }
	}
}

#[repr(C)]
pub struct SSpatialLayerConfig {
	pub iVideoWidth: c_int,
	pub iVideoHeight: c_int,
	pub fFrameRate: f32,
	pub iSpatialBitrate: c_int,
	pub iMaxSpatialBitrate: c_int,
	pub uiProfileIdc: c_int,
	pub uiLevelIdc: c_int,
	pub iDLayerQp: c_int,
	pub sSliceArgument: SSliceArgument,
	pub bVideoSignalTypePresent: bool,
	pub uiVideoFormat: u8,
	pub bFullRange: bool,
	pub bColorDescriptionPresent: bool,
	pub uiColorPrimaries: u8,
	pub uiTransferCharacteristics: u8,
	pub uiColorMatrix: u8,
	pub bAspectRatioPresent: bool,
	pub eAspectRatio: c_int,
	pub sAspectRatioExtWidth: u16,
	pub sAspectRatioExtHeight: u16,
}

#[repr(C)]
pub struct SSliceArgument {
	pub uiSliceMode: c_int,
	pub uiSliceNum: u32,
	pub uiSliceMbNum: [u32; 35],
	pub uiSliceSizeConstraint: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct SSourcePicture {
	pub iColorFormat: c_int,
	pub iStride: [c_int; 4],
	pub pData: [*mut u8; 4],
	pub iPicWidth: c_int,
	pub iPicHeight: c_int,
	pub uiTimeStamp: i64,
	pub bPsnrY: bool,
	pub bPsnrU: bool,
	pub bPsnrV: bool,
}

#[repr(C)]
pub struct SFrameBSInfo {
	pub iLayerNum: c_int,
	pub sLayerInfo: [SLayerBSInfo; 128],
	pub eFrameType: c_int,
	pub iFrameSizeInBytes: c_int,
	pub uiTimeStamp: i64,
}

impl Default for SFrameBSInfo {
	fn default() -> Self {
		// SAFETY: all fields are numbers, booleans or raw pointers, each valid at zero.
		unsafe { std::mem::zeroed() }
	}
}

#[repr(C)]
pub struct SLayerBSInfo {
	pub uiTemporalId: u8,
	pub uiSpatialId: u8,
	pub uiQualityId: u8,
	pub eFrameType: c_int,
	pub uiLayerType: u8,
	pub iSubSeqId: c_int,
	pub iNalCount: c_int,
	pub pNalLengthInByte: *mut c_int,
	pub pBsBuf: *mut u8,
	pub rPsnr: [f32; 3],
}
