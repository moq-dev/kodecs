//! Refusing what the GPU, or this decoder, cannot decode.

use std::sync::Mutex;

use super::{Chroma, Codec, Error};
use crate::{
	cuda::{check as check_status, lock, Device, Size},
	cuvid,
	sys::cuviddec::{cudaVideoChromaFormat, cudaVideoSurfaceFormat, CUVIDDECODECAPS},
};

/// What is known of the coded size.
#[derive(Debug, Clone, Copy)]
pub(super) enum Coded {
	Unknown,
	/// At least this: the coded size can exceed the picture's by its cropping.
	AtLeast(Size),
	/// A sequence header's.
	Exact(Size),
}

/// Refuse a format other than the 8-bit 4:2:0 that NV12 holds.
pub(super) fn check_format(chroma: Chroma, bit_depth: u8) -> Result<(), Error> {
	if (chroma, bit_depth) != (Chroma::Yuv420, 8) {
		return Err(Error::Unsupported(format!(
			"{bit_depth}-bit {chroma:?}, where only 8-bit Yuv420 fits NV12"
		)));
	}
	Ok(())
}

/// Refuse 8-bit 4:2:0 `codec` pictures of the `coded` size unless the GPU decodes them into NV12.
///
/// # Safety
///
/// `device`'s context must be current.
pub(super) unsafe fn check(api: &cuvid::Api, device: &dyn Device, codec: Codec, coded: Coded) -> Result<(), Error> {
	// SAFETY: the caller made the context current.
	let caps = unsafe { query(api, device, codec) }?;
	if caps.bIsSupported == 0 {
		return Err(Error::Unsupported(format!("this GPU cannot decode {codec:?}")));
	}
	if caps.nOutputFormatMask & (1 << cudaVideoSurfaceFormat::cudaVideoSurfaceFormat_NV12.0) == 0 {
		return Err(Error::Unsupported(format!(
			"this GPU cannot decode {codec:?} into NV12"
		)));
	}
	let (size, exact) = match coded {
		Coded::Unknown => return Ok(()),
		Coded::AtLeast(size) => (size, false),
		Coded::Exact(size) => (size, true),
	};
	// cuviddec.h: CodedWidth*CodedHeight/256 must not exceed nMaxMBCount.
	let macroblocks = u64::from(size.width) * u64::from(size.height) / 256;
	let above =
		size.width > caps.nMaxWidth || size.height > caps.nMaxHeight || macroblocks > u64::from(caps.nMaxMBCount);
	// A picture cropped below the minimum may still be coded above it.
	let below = exact && (size.width < caps.nMinWidth.into() || size.height < caps.nMinHeight.into());
	if above || below {
		return Err(Error::Unsupported(format!(
			"{size} is outside this GPU's {codec:?} decode range of {}x{} to {}x{}, or {} macroblocks",
			caps.nMinWidth, caps.nMinHeight, caps.nMaxWidth, caps.nMaxHeight, caps.nMaxMBCount
		)));
	}
	Ok(())
}

/// What the GPU decodes of 8-bit 4:2:0 `codec`.
///
/// The driver answers one process at a time, over milliseconds, and never answers differently, so
/// ask once for each device and codec.
///
/// # Safety
///
/// `device`'s context must be current.
unsafe fn query(api: &cuvid::Api, device: &dyn Device, codec: Codec) -> Result<CUVIDDECODECAPS, crate::cuda::Error> {
	static CAPS: Mutex<Vec<(usize, CUVIDDECODECAPS)>> = Mutex::new(Vec::new());
	let ordinal = device.ordinal();
	let cached = lock(&CAPS)
		.iter()
		.find(|(device, caps)| *device == ordinal && caps.eCodecType == codec.raw())
		.map(|(_, caps)| *caps);
	if let Some(caps) = cached {
		return Ok(caps);
	}
	let mut caps = CUVIDDECODECAPS {
		eCodecType: codec.raw(),
		eChromaFormat: cudaVideoChromaFormat::cudaVideoChromaFormat_420,
		nBitDepthMinus8: 0,
		..Default::default()
	};
	// SAFETY: `caps` is initialized, and the caller made the context current.
	check_status("cuvidGetDecoderCaps", unsafe { (api.get_decoder_caps)(&mut caps) })?;
	lock(&CAPS).push((ordinal, caps));
	Ok(caps)
}
