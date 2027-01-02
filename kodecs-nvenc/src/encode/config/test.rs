use super::*;
use crate::sys::nvEncodeAPI::NVENC_INFINITE_GOPLENGTH;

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
	if config.codec == Codec::Av1 {
		// SAFETY: test fixture initializes the AV1 union arm with non-default preset bits.
		let av1 = unsafe { &mut settings.encodeCodecConfig.av1Config };
		av1.level = 0;
		av1.tier = 1;
		av1.set_outputAnnexBFormat(1);
		av1.set_disableSeqHdr(1);
		av1.set_enableIntraRefresh(1);
		av1.intraRefreshPeriod = 10;
		av1.intraRefreshCnt = 3;
		av1.set_chromaFormatIDC(0);
		av1.set_inputPixelBitDepthMinus8(2);
		av1.set_pixelBitDepthMinus8(2);
		av1.set_enableCustomTileConfig(1);
		av1.set_enableFilmGrainParams(1);
		av1.numTileColumns = 4;
		av1.numTileRows = 4;
		av1.useBFramesAsRef = NV_ENC_BFRAME_REF_MODE::NV_ENC_BFRAME_REF_MODE_EACH;
		av1.numBwdRefs = NV_ENC_NUM_REF_FRAMES::NV_ENC_NUM_REF_FRAMES_3;
	}
	config.apply(&mut settings, config.check().unwrap());
	settings
}

/// No setting lets the driver hold a picture, and each keyframe is an IDR picture with its headers.
#[test]
fn every_session_returns_each_picture_and_repeats_headers() {
	for gop in [None, NonZeroU32::new(1), NonZeroU32::new(60), NonZeroU32::new(u32::MAX)] {
		for codec in [
			Codec::H264(Profile::Baseline),
			Codec::H264(Profile::Main),
			Codec::H264(Profile::High),
			Codec::H265,
			Codec::Av1,
		] {
			let mut config = config(codec, CONSTANT);
			config.gop = gop;
			let settings = applied(&config);
			assert_eq!(settings.profileGUID, codec.profile());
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
					Codec::Av1 => {
						let av1 = settings.encodeCodecConfig.av1Config;
						assert_eq!(av1.level, NV_ENC_LEVEL::NV_ENC_LEVEL_AV1_AUTOSELECT.0);
						assert_eq!(av1.tier, NV_ENC_LEVEL::NV_ENC_TIER_AV1_0.0);
						assert_eq!(av1.outputAnnexBFormat(), 0);
						assert_eq!(av1.disableSeqHdr(), 0);
						assert_eq!(av1.enableIntraRefresh(), 0);
						assert_eq!((av1.intraRefreshPeriod, av1.intraRefreshCnt), (0, 0));
						assert_eq!(av1.chromaFormatIDC(), 1);
						assert_eq!(av1.inputPixelBitDepthMinus8(), 0);
						assert_eq!(av1.pixelBitDepthMinus8(), 0);
						assert_eq!(av1.enableCustomTileConfig(), 0);
						assert_eq!(av1.enableFilmGrainParams(), 0);
						assert_eq!((av1.numTileColumns, av1.numTileRows), (0, 0));
						assert!(av1.tileWidths.is_null() && av1.tileHeights.is_null());
						assert!(av1.filmGrainParams.is_null());
						assert_eq!(
							av1.useBFramesAsRef,
							NV_ENC_BFRAME_REF_MODE::NV_ENC_BFRAME_REF_MODE_DISABLED
						);
						assert_eq!(av1.numBwdRefs, NV_ENC_NUM_REF_FRAMES::NV_ENC_NUM_REF_FRAMES_AUTOSELECT);
						(av1.repeatSeqHdr(), av1.idrPeriod)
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

/// Each bound is set alone, for every picture type, sent unchanged on each codec's native scale.
#[test]
fn qp_bounds_are_independent() {
	let check = |codec: Codec, qp: Qp| {
		let mut config = config(codec, quality());
		config.qp = qp;
		config.check().unwrap();
		let rc = applied(&config).rcParams;
		let bound = |enabled, bound: NV_ENC_QP| {
			assert_eq!((bound.qpInterP, bound.qpInterB), (bound.qpIntra, bound.qpIntra));
			(enabled == 1).then_some(bound.qpIntra as u8)
		};
		assert_eq!(bound(rc.enableMinQP(), rc.minQP), qp.min().map(QpValue::get));
		assert_eq!(bound(rc.enableMaxQP(), rc.maxQP), qp.max().map(QpValue::get));
	};
	for qp in [
		Qp::default(),
		Qp::new(None, None).unwrap(),
		Qp::new(Some(20), None).unwrap(),
		Qp::new(None, Some(40)).unwrap(),
		Qp::new(Some(1), Some(51)).unwrap(),
		Qp::new(Some(20), Some(40)).unwrap(),
	] {
		check(Codec::H264(Profile::High), qp);
		check(Codec::H265, qp);
	}
	for qp in [
		Qp::default(),
		Qp::av1(None, None).unwrap(),
		Qp::av1(Some(0), None).unwrap(),
		Qp::av1(Some(32), None).unwrap(),
		Qp::av1(None, Some(1)).unwrap(),
		Qp::av1(None, Some(200)).unwrap(),
		Qp::av1(Some(0), Some(1)).unwrap(),
		Qp::av1(Some(0), Some(255)).unwrap(),
		Qp::av1(Some(32), Some(200)).unwrap(),
		Qp::av1(Some(51), Some(52)).unwrap(),
		Qp::av1(Some(52), Some(255)).unwrap(),
		Qp::av1(Some(255), Some(255)).unwrap(),
	] {
		check(Codec::Av1, qp);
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

	let mut av1_config = self::config(Codec::Av1, CONSTANT);
	let mut av1_points = |color| {
		av1_config.color = color;
		// SAFETY: any bytes are valid for the integers read.
		let av1 = unsafe { applied(&av1_config).encodeCodecConfig.av1Config };
		assert_eq!(av1.chromaSamplePosition, 0);
		(
			av1.colorPrimaries.0,
			av1.transferCharacteristics.0,
			av1.matrixCoefficients.0,
			av1.colorRange,
		)
	};
	assert_eq!(av1_points(Color::infer(576)), (6, 1, 6, 0));
	assert_eq!(av1_points(Color::infer(578)), (1, 1, 1, 0));
	assert_eq!(
		av1_points(color(Matrix::Bt2020, Primaries::Bt2020, Transfer::Pq)),
		(9, 16, 9, 1)
	);
	assert_eq!(
		av1_points(color(Matrix::Bt709, Primaries::Bt470bg, Transfer::Hlg)),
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
	assert!(QpValue::new(52).is_err());
	assert!(Qp::new(Some(0), Some(51)).is_err());
	assert!(Qp::new(Some(1), Some(52)).is_err());
	assert!(Qp::new(Some(31), Some(30)).is_err());
	assert!(Qp::new(Some(20), Some(40)).is_ok());

	assert!(Qp::av1(None, Some(0)).is_err());
	assert!(Qp::av1(Some(0), Some(0)).is_err());
	assert!(Qp::av1(Some(52), Some(51)).is_err());
	assert!(Qp::av1(Some(255), Some(254)).is_err());
	assert!(Qp::av1(Some(0), Some(1)).is_ok());
	assert!(Qp::av1(Some(0), Some(255)).is_ok());
	assert!(Qp::av1(Some(0), None).is_ok());
	assert!(Qp::av1(Some(52), Some(255)).is_ok());
	assert!(Qp::av1(Some(255), Some(255)).is_ok());

	// Unset bounds are equal and accepted by every codec.
	assert_eq!(Qp::default(), Qp::new(None, None).unwrap());
	assert_eq!(Qp::default(), Qp::av1(None, None).unwrap());
	assert_ne!(
		Qp::new(Some(20), Some(40)).unwrap(),
		Qp::av1(Some(20), Some(40)).unwrap()
	);

	// Wrong-scale bounds are refused in both directions.
	for qp in [
		Qp::new(Some(1), None).unwrap(),
		Qp::new(None, Some(51)).unwrap(),
		Qp::new(Some(20), Some(40)).unwrap(),
	] {
		let mut av1 = config(Codec::Av1, quality());
		av1.qp = qp;
		assert!(matches!(av1.check(), Err(Error::Invalid(msg)) if msg.contains("Qp::av1")));
	}
	for codec in [Codec::H264(Profile::High), Codec::H265] {
		for qp in [
			Qp::av1(Some(0), None).unwrap(),
			Qp::av1(None, Some(51)).unwrap(),
			Qp::av1(Some(20), Some(40)).unwrap(),
			Qp::av1(Some(52), Some(255)).unwrap(),
		] {
			let mut cfg = config(codec, quality());
			cfg.qp = qp;
			assert!(matches!(cfg.check(), Err(Error::Invalid(msg)) if msg.contains("Qp::new")));
		}
	}

	let mut config = config(Codec::H265, quality());
	config.size = Size::new(319, 240);
	assert!(config.check().is_err());
	config.size = Size::new(320, 0);
	assert!(config.check().is_err());
}

/// Compare against the original Rust validation and VBV arithmetic, including
/// values outside the range of a 32-bit intermediate.
#[test]
fn oracle_config() {
	for low in [None, Some(0), Some(1), Some(51), Some(52), Some(255)] {
		for high in [None, Some(0), Some(1), Some(51), Some(52), Some(255)] {
			let (lo, hi) = (low.unwrap_or(1), high.unwrap_or(51));
			assert_eq!(Qp::new(low, high).is_ok(), 0 < lo && lo <= hi && hi <= 51);
			let (av1_lo, av1_hi) = (low.unwrap_or(0), high.unwrap_or(255));
			assert_eq!(Qp::av1(low, high).is_ok(), av1_lo <= av1_hi && av1_hi > 0);
		}
	}
	for codec in [Codec::H264(Profile::High), Codec::H265, Codec::Av1] {
		let is_av1 = codec == Codec::Av1;
		for (qp, allowed) in [
			(Qp::default(), true),
			(Qp::new(None, None).unwrap(), true),
			(Qp::av1(None, None).unwrap(), true),
			(Qp::new(Some(20), Some(40)).unwrap(), !is_av1),
			(Qp::av1(Some(20), Some(40)).unwrap(), is_av1),
		] {
			let mut c = config(codec, CONSTANT);
			c.qp = qp;
			assert_eq!(c.check().is_ok(), allowed, "{codec:?} {qp:?}");
		}
	}
	let mut c = config(Codec::H265, CONSTANT);
	for width in [0, 1, 2, 1920, u32::MAX - 1, u32::MAX] {
		for height in [0, 1, 2, 1080, u32::MAX - 1, u32::MAX] {
			for depth in (1..=9).chain([usize::MAX]) {
				c.size = Size::new(width, height);
				c.queue_depth = NonZeroUsize::new(depth).unwrap();
				let even = |n: u32| n != 0 && n.is_multiple_of(2);
				assert_eq!(c.check().is_ok(), even(width) && even(height) && depth <= 8);
			}
		}
	}
	let values = [1, 2, 51, 65_536, 4_000_000, u32::MAX - 1, u32::MAX].map(|n| NonZeroU32::new(n).unwrap());
	for bitrate in values {
		for buffer in values {
			for new in values {
				let want = u128::from(buffer.get()) * u128::from(new.get()) / u128::from(bitrate.get());
				let want = u32::try_from(want).ok().and_then(NonZeroU32::new);
				for rate in [
					Rate::Constant { bitrate, buffer },
					Rate::Quality {
						bitrate,
						buffer,
						level: QualityLevel(51),
					},
				] {
					let actual = rate.at(new).ok().map(|mut r| {
						let (bits, size) = r.parts();
						assert_eq!(*bits, new);
						*size
					});
					assert_eq!(actual, want);
				}
			}
		}
	}
}

#[test]
#[cfg_attr(miri, ignore = "exhaustive sweep covered by the host suite")]
fn oracle_quantizers() {
	for low in 0..=u8::MAX {
		let valid = |n| (1..=51).contains(&n);
		assert_eq!(QualityLevel::new(low).is_ok(), valid(low));
		assert_eq!(QpValue::new(low).is_ok(), valid(low));
		for high in 0..=u8::MAX {
			assert_eq!(
				Qp::new(Some(low), Some(high)).is_ok(),
				valid(low) && valid(high) && low <= high
			);
			assert_eq!(Qp::av1(Some(low), Some(high)).is_ok(), low <= high && high > 0);
		}
	}
}

#[test]
fn unwind_safe() {
	fn check<T: std::panic::RefUnwindSafe>() {}
	check::<Config>();
	check::<crate::api::Ring>();
	check::<crate::api::Batch>();
}
