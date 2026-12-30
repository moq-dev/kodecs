use super::*;
use crate::policy::{Crop, Modes, Timestamps, buffer_bytes, check_qp, crop, is_keyframe, pack_nv12, select_mode};

fn nz(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

fn fps(numerator: u32, denominator: u32) -> FrameRate {
	FrameRate {
		numerator: nz(numerator),
		denominator: nz(denominator),
	}
}

fn config() -> Config {
	Config::new(
		Profile::H264High,
		nz(640),
		nz(480),
		fps(30, 1),
		RateControl::Capped(nz(1_000_000)),
	)
}

#[test]
fn config_validation() {
	config().validate().unwrap();
	let refused = |edit: fn(&mut Config)| {
		let mut config = config();
		edit(&mut config);
		assert!(matches!(config.validate(), Err(Error::Invalid(_))), "{config:?}");
	};
	refused(|c| c.width = nz(641));
	refused(|c| c.height = nz(481));
	refused(|c| (c.width, c.height) = (nz(1 << 20), nz(1 << 20)));
	refused(|c| c.frame_rate = fps(10_000_001, 1));
	refused(|c| c.max_qp = Some(52));
	refused(|c| (c.min_qp, c.max_qp) = (Some(30), Some(29)));
}

#[test]
fn mode_follows_what_the_mft_lists() {
	let capped = RateControl::Capped(nz(1000));
	let constant = RateControl::Constant(nz(1000));
	let modes = |peak_constrained_vbr, cbr| {
		Some(Modes {
			peak_constrained_vbr,
			cbr,
		})
	};
	assert_eq!(select_mode(capped, modes(true, true)), Ok(Mode::PeakConstrainedVbr));
	assert_eq!(select_mode(capped, modes(false, true)), Ok(Mode::Cbr));
	assert_eq!(select_mode(capped, None), Ok(Mode::Cbr));
	assert_eq!(select_mode(constant, modes(true, true)), Ok(Mode::Cbr));
	assert_eq!(select_mode(constant, None), Ok(Mode::Cbr));
	for (request, listed) in [
		(constant, modes(true, false)),
		(constant, modes(false, false)),
		(capped, modes(false, false)),
	] {
		assert!(matches!(select_mode(request, listed), Err(Error::Unsupported(_))));
	}
}

#[test]
fn rate_buffer_holds_three_frames() {
	assert_eq!(buffer_bytes(nz(2_400_000), fps(30, 1)), nz(30_000));
	assert_eq!(buffer_bytes(nz(1), fps(30, 1)), nz(1));
	assert_eq!(buffer_bytes(NonZeroU32::MAX, fps(1, u32::MAX)), NonZeroU32::MAX);
}

#[test]
fn qp_stays_in_the_advertised_range() {
	check_qp(20, None).unwrap();
	check_qp(20, Some((20, 20))).unwrap();
	assert!(check_qp(19, Some((20, 51))).is_err());
}

#[test]
fn keyframes_come_from_slice_headers() {
	let h264 = |tail: &[u8]| {
		let mut unit = vec![0, 0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2];
		unit.extend(tail);
		is_keyframe(Codec::H264, &unit)
	};
	assert_eq!(h264(&[0, 0, 1, 0x65, 3]), Ok(true));
	assert_eq!(h264(&[0, 0, 0, 1, 0x41, 3]), Ok(false));
	// An end-of-sequence NAL unit is its header alone.
	assert_eq!(h264(&[0, 0, 1, 0x65, 3, 0, 0, 1, 0x0a]), Ok(true));
	assert!(h264(&[]).is_err(), "parameter sets without a picture");
	assert!(h264(&[0, 0, 1]).is_err(), "empty NAL unit");
	assert!(h264(&[0, 0, 1, 0xe5, 3]).is_err(), "forbidden bit");

	assert_eq!(is_keyframe(Codec::H265, &[0, 0, 1, 0x26, 1, 9]), Ok(true));
	assert_eq!(is_keyframe(Codec::H265, &[0, 0, 1, 0x02, 1, 9]), Ok(false));
	assert!(is_keyframe(Codec::H265, &[0x26, 1, 9]).is_err(), "no start code");
	assert!(is_keyframe(Codec::H265, &[]).is_err());
}

#[test]
fn nv12_rows_lose_their_padding() {
	let data: Vec<u8> = (0..4 * 6).collect();
	// The last row's two padding bytes are optional.
	let mut frame = Nv12Frame {
		width: nz(2),
		height: nz(4),
		stride: 4,
		data: &data[..22],
	};
	frame.validate().unwrap();
	let mut packed = [0; 12];
	pack_nv12(frame, &mut packed);
	assert_eq!(packed, [0, 1, 4, 5, 8, 9, 12, 13, 16, 17, 20, 21]);

	frame.data = &data[..21];
	assert!(frame.validate().is_err());
	(frame.data, frame.stride) = (&data, 1);
	assert!(frame.validate().is_err());
	frame.stride = usize::MAX;
	assert!(frame.validate().is_err());
}

#[test]
fn crop_stays_inside_the_coded_picture() {
	let expect = |coded, x, y, width, height| {
		Ok(Crop {
			coded,
			x,
			y,
			width: nz(width),
			height: nz(height),
		})
	};
	assert_eq!(crop((1920, 1088), None), expect((1920, 1088), 0, 0, 1920, 1088));
	assert_eq!(
		crop((1920, 1088), Some((0, 0, 1920, 1080))),
		expect((1920, 1088), 0, 0, 1920, 1080)
	);
	assert_eq!(crop((64, 64), Some((2, 4, 62, 60))), expect((64, 64), 2, 4, 62, 60));
	for aperture in [
		(0, 0, 1920, 1090),
		(2, 0, 1920, 1080),
		(-2, 0, 64, 64),
		(0, 0, 0, 0),
		(1, 0, 64, 64),
		(0, 0, 63, 64),
		(i64::MAX, 0, 2, 2),
	] {
		assert!(crop((1920, 1088), Some(aperture)).is_err(), "{aperture:?}");
	}
	assert!(crop((0, 0), None).is_err());
}

#[test]
fn cropping_keeps_both_planes_aligned() {
	let coded: Vec<u8> = (0..4 * 6).collect();
	let whole = crop((4, 4), None).unwrap();
	assert_eq!(whole.pack(&coded).unwrap(), coded);
	let corner = crop((4, 4), Some((2, 2, 2, 2))).unwrap();
	assert_eq!(corner.pack(&coded).unwrap(), [10, 11, 14, 15, 22, 23]);
	assert!(corner.pack(&coded[1..]).is_err());
}

#[test]
fn timestamps_pair_by_sample_time() {
	let mut timestamps = Timestamps::default();
	timestamps.submit(100, 11);
	timestamps.submit(200, 22);
	timestamps.submit(300, 33);
	assert!(timestamps.contains(200));
	assert_eq!(timestamps.take(Some(200)), Some(22));
	assert!(!timestamps.contains(200));
	assert_eq!(timestamps.take(None), Some(11));
	assert_eq!(timestamps.take(Some(999)), Some(33));
	assert_eq!(timestamps.take(Some(100)), None);
}

#[test]
fn timestamps_stay_bounded_without_pictures() {
	let mut timestamps = Timestamps::default();
	for time in 0..10_000 {
		timestamps.submit(time, -time);
	}
	assert!(!timestamps.contains(9_000));
	assert_eq!(timestamps.take(Some(9_990)), Some(-9_990));
	timestamps.clear();
	assert_eq!(timestamps.take(None), None);
}

#[test]
fn fractional_rates_do_not_drift() {
	let ntsc = fps(30_000, 1001);
	assert_eq!(ntsc.timestamp(0), Ok(0));
	assert_eq!(ntsc.timestamp(1), Ok(333_666));
	// 30000 frames last exactly 1001 seconds.
	assert_eq!(ntsc.timestamp(30_000), Ok(10_010_000_000));
	assert!(ntsc.timestamp(u64::MAX).is_err());
}
