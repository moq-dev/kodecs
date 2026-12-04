//! OpenH264's decoder, and its [`Encoder`], loaded at runtime from the library the `.#reference`
//! Nix shell builds.
//!
//! The `.#reference` shell exports the path of upstream's own OpenH264 build in
//! `KODECS_OPENH264`, with its SIMD kernels assembled. `openh264-sys2`'s source build only manages that when NASM happens to
//! be on PATH the first time its build script runs, and never builds the AVX2 or ARM kernels.
//!
//! This calls OpenH264's C API directly rather than through the `openh264` crate, whose wrapper
//! flushes a picture after every call by default, out of output order on streams with B-frames,
//! and has no way to carry an access unit's id through to its picture.

use std::ffi::c_void;
use std::ptr::{null_mut, slice_from_raw_parts};
use std::sync::OnceLock;

use openh264_sys2::{
	DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER, DECODER_OPTION_TRACE_LEVEL, ISVCDecoder, SBufferInfo,
	SDecodingParam, VIDEO_BITSTREAM_DEFAULT, WELS_LOG_QUIET, libloading::APILoader,
};

use kodecs_h264::{NaluType, Sps, split_annex_b};
use kodecs_h264_harness::{Decoder, Error, Picture, Plane, Result};

mod encoder;

pub use encoder::{Encoder, MAX_THREADS};

/// An OpenH264 decoder on one thread, with error concealment off.
pub struct OpenH264 {
	decoder: *mut ISVCDecoder,
	/// The picture the last call output, which OpenH264 keeps until the next call.
	ready: Option<([*mut u8; 3], SBufferInfo)>,
	flushing: bool,
	/// Whether `Initialize` succeeded, so `Drop` must `Uninitialize`.
	initialized: bool,
	/// The widest and tallest coded picture of any SPS sent, which bounds every output picture.
	coded: (usize, usize),
}

impl OpenH264 {
	/// Creates a decoder.
	pub fn new() -> Result<Self> {
		let mut decoder = null_mut();
		// SAFETY: WelsCreateDecoder writes a decoder, or leaves null on failure.
		let created = unsafe { library().WelsCreateDecoder(&mut decoder) };
		if created != 0 || decoder.is_null() {
			return Err(fail(created as i32));
		}
		let mut this = Self {
			decoder,
			ready: None,
			flushing: false,
			initialized: false,
			coded: (0, 0),
		};

		let mut params = SDecodingParam::default();
		// eEcActiveIdc stays ERROR_CON_DISABLE: a reference decoder reports errors, never hides them.
		params.sVideoProperty.eVideoBsType = VIDEO_BITSTREAM_DEFAULT;
		// SAFETY: the decoder was just created and the params outlive the call.
		let initialized = unsafe { (this.vtable().Initialize.unwrap())(this.decoder, &params) };
		if initialized != 0 {
			return Err(fail(initialized as i32));
		}
		this.initialized = true;
		let mut quiet = WELS_LOG_QUIET;
		// SAFETY: the trace level option reads one int.
		let set = unsafe {
			(this.vtable().SetOption.unwrap())(
				this.decoder,
				DECODER_OPTION_TRACE_LEVEL,
				(&raw mut quiet).cast::<c_void>(),
			)
		};
		if set != 0 {
			return Err(fail(set as i32));
		}
		Ok(this)
	}

	fn vtable(&self) -> &openh264_sys2::ISVCDecoderVtbl {
		// SAFETY: a created decoder points at its vtable until WelsDestroyDecoder.
		unsafe { &**self.decoder }
	}

	fn remaining(&mut self) -> Result<i32> {
		let mut frames = 0i32;
		// SAFETY: the option writes one int.
		let got = unsafe {
			(self.vtable().GetOption.unwrap())(
				self.decoder,
				DECODER_OPTION_NUM_OF_FRAMES_REMAINING_IN_BUFFER,
				(&raw mut frames).cast::<c_void>(),
			)
		};
		match got {
			0 => Ok(frames),
			err => Err(fail(err as i32)),
		}
	}
}

impl Decoder for OpenH264 {
	fn send(&mut self, au: &[u8], id: u64) -> Result<()> {
		let len = i32::try_from(au.len()).map_err(|_| Error::Unsupported("an access unit over 2 GiB".into()))?;
		let mut dst = [null_mut(); 3];
		let mut info = SBufferInfo {
			uiInBsTimeStamp: id,
			..Default::default()
		};
		self.ready = None;
		// OpenH264 2.7.0's crop check is signed, so a crop past the picture can make it report more
		// rows than it allocated (au_parser.cpp). kodecs-h264's parser bounds crops (7.4.2.1.1), so
		// every SPS goes through it first, and a subset SPS, whose crop it doesn't read, is refused.
		let mut rest = au;
		while let Some(nal) = split_annex_b(&mut rest, au.len())? {
			match nal.first().map(|header| NaluType::new(header & 0x1f)) {
				Some(NaluType::Sps) => {
					let sps = Sps::parse(nal, au.len())?;
					self.coded.0 = self.coded.0.max(16 * sps.width_mbs as usize);
					self.coded.1 = self.coded.1.max(16 * sps.height_mbs as usize);
				}
				Some(NaluType::SubsetSps) => return Err(Error::Unsupported("a subset SPS".into())),
				_ => {}
			}
		}
		// SAFETY: `au` is `len` bytes, and `dst` and `info` outlive the call.
		let state = unsafe {
			(self.vtable().DecodeFrameNoDelay.unwrap())(self.decoder, au.as_ptr(), len, dst.as_mut_ptr(), &mut info)
		};
		if state != 0 {
			return Err(fail(state));
		}
		if info.iBufferStatus == 1 {
			self.ready = Some((dst, info));
		}
		Ok(())
	}

	fn flush(&mut self) -> Result<()> {
		self.flushing = true;
		Ok(())
	}

	fn receive(&mut self) -> Result<Option<Picture<'_>>> {
		if self.ready.is_none() && self.flushing && self.remaining()? > 0 {
			let mut dst = [null_mut(); 3];
			let mut info = SBufferInfo::default();
			// SAFETY: `dst` and `info` outlive the call.
			let state = unsafe { (self.vtable().FlushFrame.unwrap())(self.decoder, dst.as_mut_ptr(), &mut info) };
			if state != 0 {
				return Err(fail(state));
			}
			if info.iBufferStatus == 1 {
				self.ready = Some((dst, info));
			}
		}

		let Some((dst, info)) = self.ready.take() else {
			return Ok(None);
		};
		// SAFETY: a picture OpenH264 output describes itself in the system buffer variant.
		let buffer = unsafe { info.UsrData.sSystemBuffer };
		let size = |value: i32| usize::try_from(value).ok().filter(|&value| value > 0);
		let (Some(width), Some(height), Some(luma), Some(chroma)) = (
			size(buffer.iWidth),
			size(buffer.iHeight),
			size(buffer.iStride[0]),
			size(buffer.iStride[1]),
		) else {
			return Err(Error::Unsupported("OpenH264 output an empty picture".into()));
		};
		// A row wider than its stride, or a picture larger than any SPS codes, would read past the
		// planes, whatever input caused it.
		let (coded_width, coded_height) = self.coded;
		if dst.iter().any(|plane| plane.is_null())
			|| width > luma
			|| width.div_ceil(2) > chroma
			|| width > coded_width
			|| height > coded_height
		{
			return Err(Error::Unsupported(format!(
				"OpenH264 output a {width}x{height} picture that doesn't fit its strides ({luma}, {chroma}) or its coded size ({coded_width}x{coded_height})"
			)));
		}
		let strides = [luma, chroma, chroma];
		let plane = |index: usize| {
			let rows = if index == 0 { height } else { height.div_ceil(2) };
			let cols = if index == 0 { width } else { width.div_ceil(2) };
			let len = (rows - 1) * strides[index] + cols;
			// SAFETY: OpenH264 output a picture of these dimensions and strides at `dst`, each row
			// within its stride, valid until the next call into the decoder, which needs
			// `&mut self` this borrow holds.
			let data = unsafe { &*slice_from_raw_parts(dst[index].cast_const(), len) };
			Plane {
				data,
				stride: strides[index],
			}
		};
		Ok(Some(Picture {
			id: info.uiOutYuvTimeStamp,
			width,
			height,
			planes: [plane(0), plane(1), plane(2)],
		}))
	}
}

impl Drop for OpenH264 {
	fn drop(&mut self) {
		// SAFETY: the decoder was created in `new`, uninitialized only if it was initialized,
		// and destroyed once.
		unsafe {
			if self.initialized {
				(self.vtable().Uninitialize.unwrap())(self.decoder);
			}
			library().WelsDestroyDecoder(self.decoder);
		}
	}
}

/// The release `openh264-sys2`'s bindings describe.
const VERSION: (u32, u32, u32) = (2, 7, 0);

/// The `.#reference` shell's OpenH264, loaded on first use.
///
/// # Panics
///
/// When `KODECS_OPENH264` is unset or names another release.
fn library() -> &'static APILoader {
	static LIBRARY: OnceLock<APILoader> = OnceLock::new();
	LIBRARY.get_or_init(|| {
		let path = std::env::var_os("KODECS_OPENH264").unwrap_or_else(|| {
			panic!("KODECS_OPENH264 is unset: run inside `nix develop .#reference`, which builds OpenH264")
		});
		// SAFETY: OpenH264's initializers only set up its own static tables.
		let library =
			unsafe { APILoader::new(&path) }.unwrap_or_else(|err| panic!("loading {}: {err}", path.display()));
		// SAFETY: WelsGetCodecVersion takes nothing and returns a struct by value.
		let version = unsafe { library.WelsGetCodecVersion() };
		let reported = (version.uMajor, version.uMinor, version.uRevision);
		// The vtables and structs this module reads are laid out as in this release's headers.
		assert_eq!(
			reported,
			VERSION,
			"KODECS_OPENH264 names {}, another release",
			path.display()
		);
		library
	})
}

/// A nonzero `DECODING_STATE` OpenH264 returned, a mask of its `dsXxx` flags.
#[derive(Debug)]
struct State(i32);

impl std::fmt::Display for State {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "OpenH264 decoding state {:#x}", self.0)
	}
}

impl std::error::Error for State {}

fn fail(state: i32) -> Error {
	Error::Decoder(Box::new(State(state)))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// An SPS kodecs-h264's parser refuses, whose crop OpenH264 might misread, and a subset SPS,
	/// whose crop kodecs-h264 doesn't read, never reach OpenH264.
	#[test]
	fn unchecked_sps_is_refused() {
		let mut decoder = OpenH264::new().unwrap();
		// A Baseline SPS cut off after its level.
		let truncated = [0, 0, 0, 1, 0x67, 0x42, 0x00, 0x0a];
		assert!(matches!(decoder.send(&truncated, 0), Err(Error::Bitstream(_))));
		let subset = [0, 0, 0, 1, 0x6f, 0x80];
		assert!(matches!(decoder.send(&subset, 1), Err(Error::Unsupported(_))));
		assert_eq!(decoder.coded, (0, 0));
	}
}
