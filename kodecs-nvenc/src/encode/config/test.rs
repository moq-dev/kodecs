use super::*;

const CONSTANT: Rate = Rate::Constant {
	bitrate: 1_000_000,
	buffer: 100_000,
};
const QUALITY: Rate = Rate::Quality {
	level: 30,
	bitrate: 4_000_000,
	buffer: 400_000,
};

fn config(codec: Codec, rate: Rate) -> Config {
	Config::new(codec, Size::new(320, 240), Framerate::new(30, 1), rate, Color::BT709)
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
	assert_eq!(rc(QUALITY), (Mode::NV_ENC_PARAMS_RC_VBR, 0, 4_000_000, 400_000, 30));
}

/// Each bound is set alone, for every picture type.
#[test]
fn qp_bounds_are_independent() {
	for qp in [
		Qp::default(),
		Qp {
			min: Some(20),
			max: None,
		},
		Qp {
			min: None,
			max: Some(40),
		},
		Qp {
			min: Some(20),
			max: Some(40),
		},
	] {
		let mut config = config(Codec::H265, QUALITY);
		config.qp = qp;
		config.check().unwrap();
		let rc = applied(&config).rcParams;
		let bound = |enabled, bound: NV_ENC_QP| {
			assert_eq!((bound.qpInterP, bound.qpInterB), (bound.qpIntra, bound.qpIntra));
			(enabled == 1).then_some(bound.qpIntra as u8)
		};
		assert_eq!(bound(rc.enableMinQP(), rc.minQP), qp.min);
		assert_eq!(bound(rc.enableMaxQP(), rc.maxQP), qp.max);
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
	let quality = |bitrate, buffer| Rate::Quality {
		level: 30,
		bitrate,
		buffer,
	};
	assert_eq!(QUALITY.at(1_000_001).unwrap(), quality(1_000_001, 100_000));
	assert_eq!(
		CONSTANT.at(3_000_000).unwrap(),
		Rate::Constant {
			bitrate: 3_000_000,
			buffer: 300_000
		}
	);
	// A zero would mean the driver's own default, and the buffer must fit.
	assert!(CONSTANT.at(0).is_err());
	assert!(CONSTANT.at(9).is_err());
	assert!(quality(1, 2).at(u32::MAX).is_err());
}

#[test]
fn impossible_configurations_are_refused() {
	config(Codec::H265, QUALITY).check().unwrap();
	type Break = fn(&mut Config);
	let refused: [(&str, Break); 13] = [
		("319x240", |config| config.size.width = 319),
		("320x0", |config| config.size.height = 0),
		("0/1", |config| config.framerate.numerator = 0),
		("30/0", |config| config.framerate.denominator = 0),
		("bitrate", |config| {
			config.rate = Rate::Constant { bitrate: 0, buffer: 1 }
		}),
		("buffer", |config| {
			config.rate = Rate::Constant { bitrate: 1, buffer: 0 }
		}),
		("level 0", |config| {
			config.rate = Rate::Quality {
				level: 0,
				bitrate: 1,
				buffer: 1,
			};
		}),
		("level 52", |config| {
			config.rate = Rate::Quality {
				level: 52,
				bitrate: 1,
				buffer: 1,
			};
		}),
		("bitrate", |config| {
			config.rate = Rate::Quality {
				level: 1,
				bitrate: 0,
				buffer: 1,
			};
		}),
		("buffer", |config| {
			config.rate = Rate::Quality {
				level: 1,
				bitrate: 1,
				buffer: 0,
			};
		}),
		("52", |config| config.qp.max = Some(52)),
		("52", |config| config.qp.min = Some(52)),
		("31", |config| {
			config.qp = Qp {
				min: Some(31),
				max: Some(30),
			}
		}),
	];
	for (reason, break_it) in refused {
		let mut config = config(Codec::H265, QUALITY);
		break_it(&mut config);
		match config.check() {
			Err(Error::Invalid(message)) => assert!(message.contains(reason), "{message}"),
			other => panic!("{reason}: {other:?}"),
		}
	}
}
