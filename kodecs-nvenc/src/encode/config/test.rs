use super::*;

const CONSTANT: Rate = Rate::Constant {
	bitrate: NonZeroU32::new(1_000_000).unwrap(),
	buffer: NonZeroU32::new(100_000).unwrap(),
};

fn quality() -> Rate {
	Rate::Quality {
		level: QualityLevel::new(30).unwrap(),
		bitrate: NonZeroU32::new(4_000_000).unwrap(),
		buffer: NonZeroU32::new(400_000).unwrap(),
	}
}

fn config(codec: Codec, rate: Rate) -> Config {
	Config::new(
		codec,
		Size::new(320, 240),
		Framerate::new(NonZeroU32::new(30).unwrap(), NonZeroU32::new(1).unwrap()),
		rate,
		Color::BT709,
	)
}

fn applied(config: &Config) -> NV_ENC_CONFIG {
	let mut settings = NV_ENC_CONFIG {
		frameIntervalP: 3,
		..Default::default()
	};
	settings.rcParams.set_enableLookahead(1);
	settings.rcParams.set_enableExtLookahead(1);
	// A preset may set one, which would hold a constant quality to it.
	settings.rcParams.averageBitRate = 7;
	config.apply(&mut settings);
	settings
}

/// No setting lets the driver hold a picture, and each keyframe is an IDR picture with its headers.
#[test]
fn every_session_returns_each_picture_and_repeats_headers() {
	for gop in [None, NonZeroU32::new(60)] {
		for codec in [Codec::H264(Profile::High), Codec::H265] {
			let mut config = config(codec, CONSTANT);
			config.gop = gop;
			let settings = applied(&config);
			assert_eq!(settings.frameIntervalP, 1);
			assert_eq!(settings.rcParams.enableLookahead(), 0);
			assert_eq!(settings.rcParams.enableExtLookahead(), 0);
			let expected = gop.map_or(NVENC_INFINITE_GOPLENGTH, NonZeroU32::get);
			assert_eq!(settings.gopLength, expected);
			// SAFETY: any bytes are valid for the integers read.
			let (repeat, idr) = unsafe {
				match codec {
					Codec::H264(_) => {
						let h264 = settings.encodeCodecConfig.h264Config;
						assert_eq!(h264.h264VUIParameters.bitstreamRestrictionFlag, 1);
						(h264.repeatSPSPPS(), h264.idrPeriod)
					}
					Codec::H265 => {
						let hevc = settings.encodeCodecConfig.hevcConfig;
						(hevc.repeatSPSPPS(), hevc.idrPeriod)
					}
				}
			};
			assert_eq!((repeat, idr), (1, expected));
		}
	}
}

#[test]
fn rates_become_rate_control() {
	let rc = |rate| {
		let rc = applied(&config(Codec::H265, rate)).rcParams;
		assert_eq!(rc.vbvInitialDelay, rc.vbvBufferSize);
		(
			rc.rateControlMode,
			rc.averageBitRate,
			rc.maxBitRate,
			rc.vbvBufferSize,
			rc.targetQuality,
		)
	};
	type Mode = NV_ENC_PARAMS_RC_MODE;
	assert_eq!(rc(CONSTANT), (Mode::NV_ENC_PARAMS_RC_CBR, 1_000_000, 0, 100_000, 0));
	assert_eq!(rc(quality()), (Mode::NV_ENC_PARAMS_RC_VBR, 0, 4_000_000, 400_000, 30));
}

/// Each bound is set alone, for every picture type.
#[test]
fn qp_bounds_are_independent() {
	for qp in [
		Qp::default(),
		Qp::new(Some(20), None).unwrap(),
		Qp::new(None, Some(40)).unwrap(),
		Qp::new(Some(20), Some(40)).unwrap(),
	] {
		let mut config = config(Codec::H265, quality());
		config.qp = qp;
		config.check().unwrap();
		let rc = applied(&config).rcParams;
		let bound = |enabled, bound: NV_ENC_QP| {
			assert_eq!((bound.qpInterP, bound.qpInterB), (bound.qpIntra, bound.qpIntra));
			(enabled == 1).then_some(bound.qpIntra as u8)
		};
		assert_eq!(bound(rc.enableMinQP(), rc.minQP), qp.min().map(QpValue::get));
		assert_eq!(bound(rc.enableMaxQP(), rc.maxQP), qp.max().map(QpValue::get));
	}
}

/// The ISO/IEC 23091-2 code points, which the driver writes into the stream.
#[test]
fn colors_become_code_points() {
	let mut config = config(Codec::H264(Profile::Main), CONSTANT);
	// The caller's, though 240 rows would infer BT.601.
	assert_eq!(config.color, Color::BT709);
	let mut points = |color| {
		config.color = color;
		// SAFETY: any bytes are valid for the integers read.
		let vui = unsafe { applied(&config).encodeCodecConfig.h264Config.h264VUIParameters };
		assert_eq!(
			(vui.videoSignalTypePresentFlag, vui.colourDescriptionPresentFlag),
			(1, 1)
		);
		(
			vui.colourPrimaries.0,
			vui.transferCharacteristics.0,
			vui.colourMatrix.0,
			vui.videoFullRangeFlag,
		)
	};
	assert_eq!(points(Color::infer(576)), (6, 1, 6, 0));
	assert_eq!(points(Color::infer(578)), (1, 1, 1, 0));
	let color = |matrix, primaries, transfer| Color {
		matrix,
		primaries,
		transfer,
		full_range: true,
	};
	assert_eq!(
		points(color(Matrix::Bt2020, Primaries::Bt2020, Transfer::Pq)),
		(9, 16, 9, 1)
	);
	assert_eq!(
		points(color(Matrix::Bt709, Primaries::Bt470bg, Transfer::Hlg)),
		(5, 18, 1, 1)
	);
}

#[test]
fn a_new_bitrate_keeps_the_time_the_buffer_lasts() {
	let quality_at = |bitrate, buffer| Rate::Quality {
		level: QualityLevel::new(30).unwrap(),
		bitrate: NonZeroU32::new(bitrate).unwrap(),
		buffer: NonZeroU32::new(buffer).unwrap(),
	};
	assert_eq!(
		quality().at(NonZeroU32::new(1_000_001).unwrap()).unwrap(),
		quality_at(1_000_001, 100_000)
	);
	assert_eq!(
		CONSTANT.at(NonZeroU32::new(3_000_000).unwrap()).unwrap(),
		Rate::Constant {
			bitrate: NonZeroU32::new(3_000_000).unwrap(),
			buffer: NonZeroU32::new(300_000).unwrap()
		}
	);
	assert!(CONSTANT.at(NonZeroU32::new(9).unwrap()).is_err());
	assert!(quality_at(1, 2).at(NonZeroU32::MAX).is_err());
}

#[test]
fn impossible_configurations_are_refused() {
	assert!(QualityLevel::new(0).is_err());
	assert!(QualityLevel::new(52).is_err());
	assert!(QpValue::new(0).is_err());
	assert!(Qp::new(Some(31), Some(30)).is_err());
	assert!(Qp::new(Some(20), Some(40)).is_ok());
	let mut config = config(Codec::H265, quality());
	config.size = Size::new(319, 240);
	assert!(config.check().is_err());
	config.size = Size::new(320, 0);
	assert!(config.check().is_err());
}
