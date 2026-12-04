//! VMAF through libvmaf, linked from the `.#reference` shell's build, with its default model,
//! `vmaf_v0.6.1`.

use std::ffi::c_uint;
use std::ptr::null_mut;

use kodecs_h264_harness::{Error, Result, source::Frame};

use crate::sys;

/// The mean VMAF of `distorted` against `reference`, frame by frame, from 0 to 100, computed on
/// `threads` threads.
///
/// # Panics
///
/// When the two hold different numbers of frames or frames of different sizes.
pub fn score(reference: &[Frame], distorted: &[Frame], threads: usize) -> Result<f64> {
	assert_eq!(
		reference.len(),
		distorted.len(),
		"VMAF needs a distorted frame for each reference frame"
	);
	assert!(!reference.is_empty(), "VMAF needs frames");
	let mut vmaf = Vmaf {
		context: null_mut(),
		model: null_mut(),
	};
	let config = sys::VmafConfiguration {
		log_level: sys::VmafLogLevel_VMAF_LOG_LEVEL_NONE,
		n_threads: c_uint::try_from(threads).map_err(|_| fail("too many threads", 0))?,
		n_subsample: 0,
		cpumask: 0,
		gpumask: 0,
	};
	// SAFETY: vmaf_init writes a context, or fails.
	check("vmaf_init", unsafe { sys::vmaf_init(&mut vmaf.context, config) })?;
	let mut model = sys::VmafModelConfig {
		name: c"vmaf".as_ptr(),
		flags: u64::from(sys::VmafModelFlags_VMAF_MODEL_FLAGS_DEFAULT),
	};
	// SAFETY: the config outlives the call, and the version names a model built into libvmaf.
	check("vmaf_model_load", unsafe {
		sys::vmaf_model_load(&mut vmaf.model, &mut model, c"vmaf_v0.6.1".as_ptr())
	})?;
	// SAFETY: both were created above.
	check("vmaf_use_features_from_model", unsafe {
		sys::vmaf_use_features_from_model(vmaf.context, vmaf.model)
	})?;
	for (index, (a, b)) in reference.iter().zip(distorted).enumerate() {
		assert_eq!((a.width, a.height), (b.width, b.height), "frames of different sizes");
		let (mut a, mut b) = (picture(a)?, picture(b)?);
		let index = c_uint::try_from(index).map_err(|_| fail("too many frames", 0))?;
		// SAFETY: both pictures were allocated by libvmaf, which takes them over.
		check("vmaf_read_pictures", unsafe {
			sys::vmaf_read_pictures(vmaf.context, &mut a, &mut b, index)
		})?;
	}
	// SAFETY: null pictures flush the feature extractors.
	check("vmaf_read_pictures", unsafe {
		sys::vmaf_read_pictures(vmaf.context, null_mut(), null_mut(), 0)
	})?;
	let mut score = 0.0;
	let last = c_uint::try_from(reference.len() - 1).map_err(|_| fail("too many frames", 0))?;
	// SAFETY: every picture from 0 to `last` was read, and `score` is writable.
	check("vmaf_score_pooled", unsafe {
		sys::vmaf_score_pooled(
			vmaf.context,
			vmaf.model,
			sys::VmafPoolingMethod_VMAF_POOL_METHOD_MEAN,
			&mut score,
			0,
			last,
		)
	})?;
	Ok(score)
}

/// A libvmaf context and model, freed on drop.
struct Vmaf {
	context: *mut sys::VmafContext,
	model: *mut sys::VmafModel,
}

impl Drop for Vmaf {
	fn drop(&mut self) {
		// SAFETY: each is null or was created by libvmaf, and is freed once.
		unsafe {
			if !self.model.is_null() {
				sys::vmaf_model_destroy(self.model);
			}
			if !self.context.is_null() {
				sys::vmaf_close(self.context);
			}
		}
	}
}

/// Copies `frame` into a picture libvmaf allocates.
fn picture(frame: &Frame) -> Result<sys::VmafPicture> {
	// SAFETY: zeroed is a valid VmafPicture, which vmaf_picture_alloc fills in.
	let mut picture: sys::VmafPicture = unsafe { std::mem::zeroed() };
	let size = |value: usize| c_uint::try_from(value).map_err(|_| fail("a frame too large", 0));
	// SAFETY: the picture is writable.
	check("vmaf_picture_alloc", unsafe {
		sys::vmaf_picture_alloc(
			&mut picture,
			sys::VmafPixelFormat_VMAF_PIX_FMT_YUV420P,
			8,
			size(frame.width)?,
			size(frame.height)?,
		)
	})?;
	for index in 0..3 {
		let (width, height) = (picture.w[index] as usize, picture.h[index] as usize);
		let stride = picture.stride[index] as usize;
		let source = frame.plane(index);
		assert_eq!(
			source.len(),
			width * height,
			"libvmaf sized plane {index} as the frame does"
		);
		for row in 0..height {
			// SAFETY: libvmaf allocated `height` rows of `stride` bytes, each at least `width`.
			unsafe {
				std::ptr::copy_nonoverlapping(
					source[row * width..].as_ptr(),
					picture.data[index].cast::<u8>().add(row * stride),
					width,
				);
			}
		}
	}
	Ok(picture)
}

fn check(call: &'static str, code: i32) -> Result<()> {
	match code {
		0 => Ok(()),
		code => Err(fail(call, code)),
	}
}

/// A libvmaf call that failed, and the negative errno it returned.
#[derive(Debug)]
struct Failure(&'static str, i32);

impl std::fmt::Display for Failure {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{} failed ({})", self.0, self.1)
	}
}

impl std::error::Error for Failure {}

fn fail(call: &'static str, code: i32) -> Error {
	Error::Measure(Box::new(Failure(call, code)))
}
