use super::cuviddec::{cudaVideoCodec, CUVIDDECODECAPS, CUVIDGETDECODESTATUS};
use super::nvcuvid::{CUAUDIOFORMAT, CUVIDEOFORMAT, CUVIDOPERATINGPOINTINFO};

/// A `T` whose every byte the driver set to `0xff`, a value no NVDEC enum lists.
///
/// # Safety
///
/// `T` must be valid for any bit pattern.
unsafe fn driver_filled<T: Default>() -> T {
	let mut value = T::default();
	// SAFETY: the write covers exactly `value`, and the caller vouches for the result.
	unsafe { std::ptr::write_bytes(&mut value, 0xff, 1) };
	value
}

#[test]
fn unlisted_nvdec_enum_values_are_numbers() {
	// SAFETY: these structs hold only integers, integer newtypes, raw pointers, and unions of them.
	let (format, caps, status, point, audio) = unsafe {
		(
			driver_filled::<CUVIDEOFORMAT>(),
			driver_filled::<CUVIDDECODECAPS>(),
			driver_filled::<CUVIDGETDECODESTATUS>(),
			driver_filled::<CUVIDOPERATINGPOINTINFO>(),
			driver_filled::<CUAUDIOFORMAT>(),
		)
	};

	assert_eq!(format.codec.0, u32::MAX);
	assert_eq!(format.chroma_format.0, u32::MAX);
	assert_eq!(caps.eCodecType.0, u32::MAX);
	assert_eq!(caps.eChromaFormat.0, u32::MAX);
	assert_eq!(status.decodeStatus.0, u32::MAX);
	assert_eq!(point.codec.0, u32::MAX);
	assert_eq!(audio.codec.0, u32::MAX);
	assert_ne!(format.codec, cudaVideoCodec::cudaVideoCodec_H264);
}
