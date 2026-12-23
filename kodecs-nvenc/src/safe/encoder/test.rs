use std::cell::RefCell;

use super::*;
use crate::{
	safe::{mock, result::ErrorKind},
	sys::nvEncodeAPI::{NVENCSTATUS, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_PRESET_P1_GUID},
};

fn handle() -> *mut c_void {
	ptr::NonNull::<u8>::dangling().as_ptr().cast()
}

fn fail(kind: ErrorKind) -> Result<(), EncodeError> {
	Err(EncodeError::new(kind, None))
}

#[test]
fn failed_open_destroys_the_partial_session() {
	let destroyed = RefCell::new(Vec::new());
	let error = open_session(
		|encoder| {
			*encoder = handle();
			fail(ErrorKind::InvalidVersion)
		},
		|encoder| {
			destroyed.borrow_mut().push(encoder);
			Ok(())
		},
	)
	.expect_err("open failed");
	assert_eq!(error.kind(), ErrorKind::InvalidVersion);
	assert!(error.cleanup().is_none());
	assert_eq!(*destroyed.borrow(), [handle()]);
}

#[test]
fn failed_destroy_keeps_the_open_error() {
	let error = open_session(
		|encoder| {
			*encoder = handle();
			fail(ErrorKind::NoEncodeDevice)
		},
		|_| fail(ErrorKind::InvalidPtr),
	)
	.expect_err("open failed");
	assert_eq!(error.kind(), ErrorKind::NoEncodeDevice);
	assert_eq!(error.cleanup().map(EncodeError::kind), Some(ErrorKind::InvalidPtr));
}

#[test]
fn failed_open_without_a_handle_destroys_nothing() {
	let error = open_session(|_| fail(ErrorKind::OutOfMemory), |_| panic!("destroyed a null session"))
		.expect_err("open failed");
	assert_eq!(error.kind(), ErrorKind::OutOfMemory);
}

#[test]
fn lookahead_and_b_frames_hold_output() {
	let mut config = NV_ENC_CONFIG::default();
	assert_eq!(held_output_reason(&config), None);

	config.frameIntervalP = 1;
	assert_eq!(held_output_reason(&config), None);

	config.rcParams.set_enableLookahead(1);
	assert!(held_output_reason(&config).is_some());
	config.rcParams.set_enableLookahead(0);

	config.rcParams.set_enableExtLookahead(1);
	assert!(held_output_reason(&config).is_some());
	config.rcParams.set_enableExtLookahead(0);

	config.frameIntervalP = 2;
	assert!(held_output_reason(&config).is_some());
	config.frameIntervalP = 0;
	assert_eq!(held_output_reason(&config), None);
}

#[test]
fn successful_open_destroys_nothing() {
	let encoder = open_session(
		|encoder| {
			*encoder = handle();
			Ok(())
		},
		|_| panic!("destroyed a live session"),
	)
	.unwrap();
	assert_eq!(encoder, handle());
}

#[test]
fn caps_asks_the_driver_about_one_codec() {
	let encoder = mock::encoder();
	mock::driver(|driver| driver.caps = (NVENCSTATUS::NV_ENC_SUCCESS, 129));
	let cap = NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN;
	assert_eq!(encoder.caps(NV_ENC_CODEC_HEVC_GUID, cap), Ok(129));
	mock::driver(|driver| {
		assert_eq!(driver.queried, [(NV_ENC_CAPS_PARAM_VER, NV_ENC_CODEC_HEVC_GUID, cap)]);
		assert_eq!(driver.calls, ["caps"]);
	});
}

#[test]
fn a_refused_caps_query_is_an_error() {
	let encoder = mock::encoder();
	mock::driver(|driver| driver.caps = (NVENCSTATUS::NV_ENC_ERR_UNSUPPORTED_PARAM, 129));
	let error = encoder
		.caps(NV_ENC_CODEC_HEVC_GUID, NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN)
		.unwrap_err();
	assert_eq!(error.kind(), ErrorKind::UnsupportedParam);
}

/// The driver starts a session at the minimum size it reports, and none narrower or shorter.
#[test]
#[ignore = "requires an NVIDIA GPU with NVENC and its driver"]
fn caps_report_the_smallest_session() {
	let context = crate::cuda::open(0).expect("no CUDA device 0");
	let encoder = || Encoder::initialize_with_cuda(context.clone()).expect("NVENC refused CUDA device 0");
	for (name, codec) in [("H.264", NV_ENC_CODEC_H264_GUID), ("H.265", NV_ENC_CODEC_HEVC_GUID)] {
		let min = |cap| u32::try_from(encoder().caps(codec, cap).unwrap()).unwrap();
		let width = min(NV_ENC_CAPS::NV_ENC_CAPS_WIDTH_MIN);
		let height = min(NV_ENC_CAPS::NV_ENC_CAPS_HEIGHT_MIN);
		println!("{name}: {width}x{height}");

		let start = |width, height| {
			let mut init = EncoderInitParams::new(codec, width, height);
			init.preset_guid(NV_ENC_PRESET_P1_GUID)
				.tuning_info(NV_ENC_TUNING_INFO::NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY)
				.framerate(30, 1)
				.enable_picture_type_decision();
			encoder()
				.start_session(NV_ENC_BUFFER_FORMAT::NV_ENC_BUFFER_FORMAT_NV12, init)
				.map(drop)
		};
		start(width, height).unwrap();
		start(width - 1, height).expect_err("a session below the minimum width started");
		start(width, height - 1).expect_err("a session below the minimum height started");
	}
}
