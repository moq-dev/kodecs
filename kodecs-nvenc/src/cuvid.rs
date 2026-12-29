//! Dynamically-loaded NVDEC (CUVID) entry points.
//!
//! The decoder API lives in `libnvcuvid` (part of the NVIDIA driver), a separate
//! library from the encoder's `libnvidia-encode`. The raw bindings in
//! [`sys`](crate::sys) declare the functions in an `extern "C"` block, but
//! calling those directly would make the *linker* require `libnvcuvid`, which a
//! GPU-less build machine doesn't have. So, like the encode side, everything is
//! resolved at runtime with dlopen, and [`Api::get`] returns an error when the
//! driver is absent so callers can fall back to another decoder.

use core::ffi::{c_int, c_uint, c_ulonglong};
use std::sync::OnceLock;

#[cfg(test)]
use cudarc::driver::sys::CUresult;

use crate::sys::cuviddec::{
	CUvideodecoder, CUVIDDECODECAPS, CUVIDDECODECREATEINFO, CUVIDPICPARAMS, CUVIDPROCPARAMS,
	CUVIDRECONFIGUREDECODERINFO,
};
use crate::sys::nvcuvid::{CUvideoparser, CUVIDPARSERPARAMS, CUVIDSOURCEDATAPACKET};

use crate::cuda::Status;
#[cfg(test)]
use crate::cuda::UnknownStatus;

// Function type aliases matching the declarations in `sys`.
type CreateVideoParser = unsafe extern "C" fn(*mut CUvideoparser, *mut CUVIDPARSERPARAMS) -> Status;
type ParseVideoData = unsafe extern "C" fn(CUvideoparser, *mut CUVIDSOURCEDATAPACKET) -> Status;
type DestroyVideoParser = unsafe extern "C" fn(CUvideoparser) -> Status;
type GetDecoderCaps = unsafe extern "C" fn(*mut CUVIDDECODECAPS) -> Status;
type CreateDecoder = unsafe extern "C" fn(*mut CUvideodecoder, *mut CUVIDDECODECREATEINFO) -> Status;
type ReconfigureDecoder = unsafe extern "C" fn(CUvideodecoder, *mut CUVIDRECONFIGUREDECODERINFO) -> Status;
type DestroyDecoder = unsafe extern "C" fn(CUvideodecoder) -> Status;
type DecodePicture = unsafe extern "C" fn(CUvideodecoder, *mut CUVIDPICPARAMS) -> Status;
type MapVideoFrame64 =
	unsafe extern "C" fn(CUvideodecoder, c_int, *mut c_ulonglong, *mut c_uint, *mut CUVIDPROCPARAMS) -> Status;
type UnmapVideoFrame64 = unsafe extern "C" fn(CUvideodecoder, c_ulonglong) -> Status;

/// The NVDEC entry points, resolved from `libnvcuvid` at runtime.
///
/// [`decode::Decoder`](crate::decode::Decoder) drives these safely. A caller that needs more drives
/// the usual CUVID flow: create a parser
/// ([`create_video_parser`](Self::create_video_parser)), feed it bitstream
/// packets, and inside the parser callbacks create a decoder, decode pictures,
/// and map/unmap the decoded frames. All calls require a current CUDA context.
pub struct Api {
	/// Creates a bitstream parser.
	#[doc(alias = "cuvidCreateVideoParser")]
	pub create_video_parser: CreateVideoParser,
	/// Feeds a bitstream packet to a parser.
	#[doc(alias = "cuvidParseVideoData")]
	pub parse_video_data: ParseVideoData,
	/// Destroys a parser.
	#[doc(alias = "cuvidDestroyVideoParser")]
	pub destroy_video_parser: DestroyVideoParser,
	/// Queries what the decoder supports for a codec and format.
	#[doc(alias = "cuvidGetDecoderCaps")]
	pub get_decoder_caps: GetDecoderCaps,
	/// Creates a decoder.
	#[doc(alias = "cuvidCreateDecoder")]
	pub create_decoder: CreateDecoder,
	/// Changes a decoder's picture size, within what it was created for, from the parser's sequence
	/// callback.
	#[doc(alias = "cuvidReconfigureDecoder")]
	pub reconfigure_decoder: ReconfigureDecoder,
	/// Destroys a decoder.
	#[doc(alias = "cuvidDestroyDecoder")]
	pub destroy_decoder: DestroyDecoder,
	/// Submits one picture to a decoder.
	#[doc(alias = "cuvidDecodePicture")]
	pub decode_picture: DecodePicture,
	/// Maps a decoded frame for reading.
	#[doc(alias = "cuvidMapVideoFrame64")]
	pub map_video_frame: MapVideoFrame64,
	/// Unmaps a frame mapped by `map_video_frame`.
	#[doc(alias = "cuvidUnmapVideoFrame64")]
	pub unmap_video_frame: UnmapVideoFrame64,
}

impl Api {
	/// The dlopen'd NVDEC API, or an error when `libnvcuvid` (or one of its
	/// symbols) is unavailable, i.e. the NVIDIA driver is not installed.
	pub fn get() -> Result<&'static Api, crate::LoadError> {
		static API: OnceLock<Result<Api, crate::LoadError>> = OnceLock::new();
		API.get_or_init(Api::load).as_ref().map_err(Clone::clone)
	}

	fn load() -> Result<Api, crate::LoadError> {
		// `.so.1` is the versioned SONAME present at runtime; `.so` is the dev
		// symlink.
		#[cfg(target_os = "linux")]
		const CANDIDATES: &[&str] = &["libnvcuvid.so.1", "libnvcuvid.so"];
		// The bindings are Linux's, so other platforms never load the driver;
		// loading always fails there with a clear error.
		#[cfg(not(target_os = "linux"))]
		const CANDIDATES: &[&str] = &[];

		// Owns the library for the process, so the resolved function pointers stay valid.
		static LIBRARY: OnceLock<libloading::Library> = OnceLock::new();
		// SAFETY: loading the NVIDIA driver library runs its initializers, which
		// is sound for driver libs.
		unsafe {
			let library = crate::loader::open(&LIBRARY, CANDIDATES)?;
			// Each symbol matches the SDK declaration, with an integer-compatible Status return.
			Ok(Api {
				create_video_parser: crate::loader::symbol(library, "cuvidCreateVideoParser")?,
				parse_video_data: crate::loader::symbol(library, "cuvidParseVideoData")?,
				destroy_video_parser: crate::loader::symbol(library, "cuvidDestroyVideoParser")?,
				get_decoder_caps: crate::loader::symbol(library, "cuvidGetDecoderCaps")?,
				create_decoder: crate::loader::symbol(library, "cuvidCreateDecoder")?,
				reconfigure_decoder: crate::loader::symbol(library, "cuvidReconfigureDecoder")?,
				destroy_decoder: crate::loader::symbol(library, "cuvidDestroyDecoder")?,
				decode_picture: crate::loader::symbol(library, "cuvidDecodePicture")?,
				map_video_frame: crate::loader::symbol(library, "cuvidMapVideoFrame64")?,
				unmap_video_frame: crate::loader::symbol(library, "cuvidUnmapVideoFrame64")?,
			})
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	#[ignore = "requires the NVIDIA decode driver"]
	fn driver_exports_decoder_api() {
		Api::get().expect("NVDEC driver entry points");
	}

	#[test]
	fn unknown_driver_status_is_an_error() {
		unsafe extern "C" fn destroy_parser(_: CUvideoparser) -> u32 {
			9
		}

		// SAFETY: Status is ABI-compatible with u32.
		let destroy: DestroyVideoParser = unsafe {
			std::mem::transmute::<unsafe extern "C" fn(CUvideoparser) -> u32, DestroyVideoParser>(destroy_parser)
		};
		// SAFETY: the stub ignores the parser pointer.
		let status = unsafe { destroy(std::ptr::null_mut()) };
		assert_eq!(CUresult::try_from(status), Err(UnknownStatus(9)));
	}

	#[test]
	fn known_driver_statuses_convert_to_cuda_results() {
		for result in [
			CUresult::CUDA_SUCCESS,
			CUresult::CUDA_ERROR_NOT_SUPPORTED,
			CUresult::CUDA_ERROR_UNKNOWN,
		] {
			assert_eq!(CUresult::try_from(Status(result as u32)), Ok(result));
		}
	}
}
