mod framing_oracle;
mod oracle;
use super::*;
use crate::fuzz::{AVC_SPS, HEVC_SPS};
use std::num::NonZeroU32;

fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

/// A configuration at `fps`, whose numbers are not zero.
fn config(profile: Profile, width: u32, height: u32, fps: (u32, u32), bitrate: u32) -> Result<Config, Error> {
	let framerate = FrameRate::new(n(fps.0), n(fps.1));
	Config::new(profile, n(width), n(height), framerate, n(bitrate))
}

#[test]
fn validates_config_and_qp_bounds() {
	assert_eq!(config(Profile::H264High, 15, 16, (30, 1), 1000), Err(Error::Dimensions));
	let mut cfg = config(Profile::H264High, 16, 16, (30, 1), 1000).unwrap();
	cfg.rate.max_qp = Some(52);
	assert_eq!(cfg.validate(), Err(Error::Quantizer));
}

#[test]
fn resolve_reports_qp_support_and_limits() {
	let cfg = config(Profile::H264High, 16, 16, (30, 1), 800_000).unwrap();
	let applied = cfg.resolve(true, true).unwrap();
	assert_eq!(applied.rate.min_qp, Some(25));
	let limits = applied.limits().unwrap();
	assert_eq!(limits[1], (100_000.0, 1.0));
	assert!((limits[0].1 - 1.0 / 6.0).abs() < 1e-9);
}

#[test]
fn framing_round_trips_avc_and_hevc() {
	let avc = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 0xc3, 0, 0, 0, 1, 0x65, 4];
	let parsed = AccessUnit::parse(Codec::H264, &avc).unwrap();
	assert!(parsed.keyframe);
	assert_eq!(parsed.sample, [0, 0, 0, 2, 0x65, 4]);
	let hevc = [
		0, 0, 1, 0x40, 1, 1, 0, 0, 1, 0x42, 1, 1, 0, 0, 1, 0x44, 1, 0x81, 0, 0, 1, 0x26, 1, 1,
	];
	let parsed = AccessUnit::parse(Codec::H265, &hevc).unwrap();
	assert!(parsed.keyframe);
	assert_eq!(parsed.parameters.ordered().unwrap().len(), 3);
	assert_eq!(parsed.sample, [0, 0, 0, 3, 0x26, 1, 1]);
}

#[test]
fn framing_rejects_truncation_and_mixed_slices() {
	assert_eq!(
		AccessUnit::parse(Codec::H264, &[1, 2]),
		Err(Error::Bitstream("expected Annex B"))
	);
	let error = EncodedFrame::from_sample(&ParameterSets::new(Codec::H264), &[0, 0, 0, 4, 1], 4, 7).unwrap_err();
	assert_eq!(error, Error::Bitstream("truncated NAL"));
	let mixed = [0, 0, 1, 1, 1, 0, 0, 1, 0x65, 1];
	assert_eq!(
		AccessUnit::parse(Codec::H264, &mixed),
		Err(Error::Bitstream("mixed random access and delta slices"))
	);
}

#[test]
fn framing_rejects_distinct_parameter_sets() {
	let input = [0, 0, 1, 0x67, 1, 0, 0, 1, 0x67, 2, 0, 0, 1, 0x65, 3];
	assert_eq!(
		AccessUnit::parse(Codec::H264, &input),
		Err(Error::Bitstream("conflicting parameter sets"))
	);
}

#[test]
fn framing_drops_extension_and_leading_nals() {
	let avc = [
		0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 0xc2, 0, 0, 1, 0x0e, 3, 0, 0, 1, 0x65, 4,
	];
	let parsed = AccessUnit::parse(Codec::H264, &avc).unwrap();
	assert_eq!(parsed.sample, [0, 0, 0, 2, 0x65, 4]);

	let hevc = [
		0, 0, 1, 0x40, 1, 1, 0, 0, 1, 0x42, 1, 2, 0, 0, 1, 0x44, 1, 0x83, 0, 0, 1, 0x52, 1, 5, 0, 0, 1, 0x26, 1, 6,
	];
	let parsed = AccessUnit::parse(Codec::H265, &hevc).unwrap();
	assert!(parsed.keyframe);
	assert_eq!(parsed.sample, [0, 0, 0, 3, 0x26, 1, 6]);
	let rasl = AccessUnit::parse(Codec::H265, &[0, 0, 1, 0x10, 1, 4]).unwrap();
	assert!(rasl.has_picture && !rasl.keyframe && rasl.picture.rasl);
	assert_eq!(rasl.sample, [0, 0, 0, 3, 0x10, 1, 4]);
}

#[test]
fn skips_rasl_only_without_the_previous_gop() {
	let unit = |nals: &[u8]| AccessUnit::parse(Codec::H265, nals).unwrap();
	let cra = unit(&[0, 0, 1, 0x2a, 1, 4]);
	let rasl = unit(&[0, 0, 1, 0x10, 1, 4]);
	let bla = unit(&[0, 0, 1, 0x20, 1, 4]);
	let idr = unit(&[0, 0, 1, 0x26, 1, 4]);
	let delta = unit(&[0, 0, 1, 2, 1, 4]);
	// The end of sequence follows the last picture, stands alone, or leads the CRA.
	let last = unit(&[0, 0, 1, 2, 1, 4, 0, 0, 1, 0x48, 1]);
	let end = unit(&[0, 0, 1, 0x48, 1]);
	let led = unit(&[0, 0, 1, 0x4a, 1, 0, 0, 1, 0x2a, 1, 4]);
	assert!(!end.has_picture);
	let mut state = api::Rasl {
		skip: false,
		ended: false,
	};
	let mut skips = |unit: &AccessUnit, restart| {
		let action = api::advance(&mut state, unit.picture, true, restart);
		unit.has_picture && action == api::Action::Ignore
	};
	for (unit, restart, expected) in [
		(&cra, true, true),
		(&cra, false, false),
		(&bla, false, true),
		(&idr, false, false),
		(&cra, true, true),
		(&idr, true, false),
		(&led, false, true),
		(&cra, false, false),
	] {
		assert!(!skips(unit, restart));
		assert_eq!(skips(&rasl, false), expected);
		assert!(!skips(&delta, false));
	}
	for ending in [&last, &end] {
		assert!(!skips(ending, false));
		assert!(!skips(&cra, false));
		assert!(skips(&rasl, false));
		assert!(!skips(&cra, false));
		assert!(!skips(&rasl, false));
	}
}

#[test]
fn keeps_a_pps_for_each_id() {
	for (codec, sps, first, second, replaced) in [
		(
			Codec::H264,
			&[0x67, 1][..],
			&[0x68, 0xe0][..],
			&[0x68, 0x58][..],
			&[0x68, 0x5c][..],
		),
		(Codec::H265, &[66, 1, 1], &[68, 1, 0x80], &[68, 1, 0x40], &[68, 1, 0x41]),
	] {
		let vps: &[&[u8]] = if codec == Codec::H265 { &[&[64, 1, 1]] } else { &[] };
		let read = |nals: &[&[u8]]| ParameterSets::from_nals(codec, nals.iter().copied()).unwrap();
		let mut sets = read(&[vps, &[sps, second, first]].concat());
		assert_eq!(sets.ordered().unwrap(), [vps, &[sps, first, second]].concat());
		assert!(!sets.update(read(&[second])).unwrap());
		assert!(sets.update(read(&[replaced])).unwrap());
		assert_eq!(sets.ordered().unwrap(), [vps, &[sps, first, replaced]].concat());
		assert!(ParameterSets::from_nals(codec, [second, replaced]).is_err());
		// A new sequence's sets leave no PPS of the old one behind.
		let next = [sps, &[9]].concat();
		assert!(sets.update(read(&[&next, first])).unwrap());
		assert_eq!(sets.ordered().unwrap(), [vps, &[&next[..], first]].concat());
	}
}

#[test]
fn reads_every_pps_id() {
	for (codec, header, max) in [(Codec::H264, &[0x68][..], 255u32), (Codec::H265, &[68, 1], 63)] {
		let nal = |id: u32| {
			let zeros = (id + 1).ilog2();
			// Then an SPS ID of zero and the stop bit.
			let bits = ((id + 1) << 2 | 3) << (29 - 2 * zeros);
			let len = (2 * zeros as usize + 3).div_ceil(8);
			[header, &bits.to_be_bytes()[..len]].concat()
		};
		let nals: Vec<_> = (0..=max).map(nal).collect();
		let sps: &[u8] = if codec == Codec::H264 { &[0x67, 1] } else { &[66, 1, 1] };
		let vps: &[&[u8]] = if codec == Codec::H265 { &[&[64, 1, 1]] } else { &[] };
		let all = vps
			.iter()
			.copied()
			.chain([sps])
			.chain(nals.iter().rev().map(Vec::as_slice));
		let sets = ParameterSets::from_nals(codec, all).unwrap();
		let ordered = sets.ordered().unwrap();
		assert_eq!(&ordered[ordered.len() - nals.len()..], nals);
		assert!(ParameterSets::from_nals(codec, [&nal(max + 1)[..]]).is_err());
		assert!(ParameterSets::from_nals(codec, [&[header, &[0]].concat()[..]]).is_err());
	}
}

#[test]
fn repeats_format_description_sei_on_keyframes() {
	let sets = ParameterSets::from_nals(
		Codec::H265,
		[&[64, 1, 2][..], &[66, 1, 3], &[68, 1, 0x80], &[78, 1, 0x89]],
	)
	.unwrap();
	assert_eq!(sets.ordered().unwrap().len(), 3);
	let key = EncodedFrame::from_sample(&sets, &[3, 0x26, 1, 5], 1, 7).unwrap();
	assert!(
		key.payload
			.ends_with(&[0, 0, 0, 1, 78, 1, 0x89, 0, 0, 0, 1, 0x26, 1, 5])
	);
	let delta = EncodedFrame::from_sample(&sets, &[3, 2, 1, 5], 1, 7).unwrap();
	assert_eq!(&delta.payload[..], [0, 0, 0, 1, 2, 1, 5]);
}

#[test]
fn accepts_an_idr_with_a_second_p_field() {
	let unit = AccessUnit::parse(Codec::H264, &[0, 0, 1, 0x65, 1, 0, 0, 1, 0x41, 2]).unwrap();
	assert!(unit.keyframe);
	assert_eq!(unit.sample, [0, 0, 0, 2, 0x65, 1, 0, 0, 0, 2, 0x41, 2]);
}

#[test]
fn invalid_sizes_rates_and_quantizers() {
	let new = |w, h, fps, bps| config(Profile::H265Main, w, h, fps, bps);
	for (w, h) in [(1, 2), (2, 1), (1 << 31, 2), (2, 1 << 31)] {
		assert_eq!(new(w, h, (30, 1), 1), Err(Error::Dimensions));
	}
	assert_eq!(new(2, 2, (1 << 31, 1), 1), Err(Error::FrameRate));
	assert_eq!(new(2, 2, (30, 1), 1 << 31), Err(Error::Bitrate));
	let mut cfg = new(2, 2, (30000, 1001), 240_000).unwrap();
	for lo in 0..=52 {
		for hi in 0..=52 {
			cfg.rate.min_qp = Some(lo);
			cfg.rate.max_qp = Some(hi);
			assert_eq!(cfg.validate().is_ok(), lo <= hi && hi <= 51);
		}
	}
}

#[test]
fn ceiling_only_affects_floor_when_supported() {
	for (profile, default) in [(Profile::H264High, 25), (Profile::H265Main, 23)] {
		let mut cfg = config(profile, 320, 240, (30000, 1001), 240_000).unwrap();
		cfg.rate.max_qp = Some(20);
		for min in [false, true] {
			for max in [false, true] {
				let report = cfg.resolve(min, max).unwrap();
				assert_eq!(report.rate.min_qp, min.then_some(if max { 20 } else { default }));
				assert_eq!(report.rate.max_qp, max.then_some(20));
				let windows = report.limits().unwrap();
				assert_eq!(windows[0].0.round(), 5005.);
				assert_eq!(windows[1], (30_000., 1.));
			}
		}
		cfg.rate.min_qp = Some(0);
		cfg.rate.frame_drops = FrameDrops::Never;
		let report = cfg.resolve(true, true).unwrap();
		assert_eq!(report.rate.min_qp, Some(0));
		assert_eq!(report.rate.max_qp, Some(20));
		assert_eq!(report.limits(), None);
	}
}

#[test]
fn converts_all_prefix_sizes_and_preserves_non_picture_nals() {
	for (codec, delimiter, sets, sei, idr, delta) in [
		(
			Codec::H264,
			&[9, 0xf0][..],
			vec![&[0x67, 1][..], &[0x68, 0xc1]],
			&[6, 128][..],
			&[0x65, 1][..],
			&[0x41, 2][..],
		),
		(
			Codec::H265,
			&[0x46, 1, 0x50][..],
			vec![&[64, 1, 2][..], &[66, 1, 3], &[68, 1, 0x84]],
			&[78, 1, 128][..],
			&[42, 1, 5][..],
			&[2, 1, 6][..],
		),
	] {
		let parameters = ParameterSets::from_nals(codec, sets.iter().copied().rev()).unwrap();
		assert_eq!(parameters.ordered().unwrap(), sets);
		for (nal, key) in [(idr, true), (delta, false)] {
			let mut expected = Vec::new();
			let headers = if key { &sets[..] } else { &[] };
			// The delimiter stays first, with the parameter sets right after it.
			for n in [delimiter]
				.into_iter()
				.chain(headers.iter().copied())
				.chain([sei, nal, nal])
			{
				expected.extend_from_slice(&[0, 0, 0, 1]);
				expected.extend_from_slice(n);
			}
			for width in [1, 2, 4] {
				let mut sample = Vec::new();
				for n in [delimiter, sei, nal, nal] {
					sample.extend_from_slice(&(n.len() as u32).to_be_bytes()[4 - width..]);
					sample.extend_from_slice(n);
				}
				let encoded = EncodedFrame::from_sample(&parameters, &sample, width, 7).unwrap();
				assert_eq!((encoded.timestamp, encoded.keyframe), (7, key));
				assert_eq!(encoded.payload, expected);
				let parsed = AccessUnit::parse(codec, &encoded.payload).unwrap();
				assert_eq!(parsed.keyframe, key);
				assert!(parsed.has_picture);
				assert_eq!(parsed.parameters.ordered().is_ok(), key);
				assert_eq!(
					EncodedFrame::from_sample(&parameters, &parsed.sample, 4, 7).unwrap(),
					encoded
				);
			}
		}
	}
}

#[test]
fn rejects_partial_or_invalid_sample_even_after_a_valid_slice() {
	let empty = ParameterSets::new(Codec::H264);
	let sample = [0, 0, 0, 2, 0x41, 1, 0, 0, 0, 3, 0x41, 2, 3];
	for end in 0..=sample.len() {
		assert_eq!(
			EncodedFrame::from_sample(&empty, &sample[..end], 4, 7).is_ok(),
			end == 6 || end == sample.len()
		);
	}
	for width in [0, 3, 5, usize::MAX] {
		assert!(EncodedFrame::from_sample(&empty, &sample, width, 7).is_err());
	}
	for tail in [
		&[0, 0, 0, 0][..],
		&[255; 4],
		&[0, 0, 0, 2, 0x81, 1],
		&[0, 0, 0, 2, 0x67, 1],
	] {
		let mut data = sample.to_vec();
		data.extend_from_slice(tail);
		assert!(EncodedFrame::from_sample(&empty, &data, 4, 7).is_err());
	}
	assert!(EncodedFrame::from_sample(&empty, &[2, 0x65, 1], 1, 7).is_err());
}

#[test]
fn refuses_empty_malformed_and_unsupported_units() {
	for input in [
		&[][..],
		&[0, 0, 1],
		&[1, 0, 0, 1, 0x41, 1],
		&[0, 0, 1, 0x41],
		&[0, 0, 1, 0x81, 1],
		&[0, 0, 1, 0x41, 1, 0, 0, 1],
		&[0, 0, 1, 0x41, 1, 0, 0, 1, 0x67, 1],
	] {
		assert!(AccessUnit::parse(Codec::H264, input).is_err(), "{input:?}");
	}
	for nal in [&[0x26][..], &[0x26, 1], &[0x26, 0, 1], &[0xa6, 1, 1]] {
		assert!(
			AccessUnit::parse(Codec::H265, &[&[0, 0, 1][..], nal].concat()).is_err(),
			"{nal:?}"
		);
	}
	let ignored = AccessUnit::parse(Codec::H265, &[0, 0, 1, 0x26, 9, 1]).unwrap();
	assert!(!ignored.has_picture && ignored.sample.is_empty());
}

#[test]
fn accumulate_replace_and_reuse_parameter_sets() {
	let mut sets = ParameterSets::new(Codec::H265);
	for kind in [68, 64, 66] {
		let header = AccessUnit::parse(Codec::H265, &[0, 0, 0, 0, 1, kind, 1, 0x82, 0, 0]).unwrap();
		assert!(!header.has_picture && header.sample.is_empty());
		assert!(sets.update(header.parameters.clone()).unwrap());
		assert!(!sets.update(header.parameters).unwrap());
		assert_eq!(sets.ordered().is_ok(), kind == 66);
	}
	let pps = ParameterSets::from_nals(Codec::H265, [&[68, 1, 0x83][..]]).unwrap();
	assert!(sets.update(pps).unwrap());
	assert_eq!(
		sets.ordered().unwrap(),
		[&[64, 1, 0x82], &[66, 1, 0x82], &[68, 1, 0x83]]
	);
	assert!(sets.sequence().is_err());
	assert!(sets.update(ParameterSets::new(Codec::H264)).is_err());
}

#[test]
fn sps_reorder_and_range() {
	for (codec, nal, depth) in [(Codec::H264, AVC_SPS, 0), (Codec::H265, HEVC_SPS, 2)] {
		assert_eq!(
			ParameterSets::from_nals(codec, [nal]).unwrap().sequence().unwrap(),
			(depth, Range::Video)
		);
	}
}

#[test]
fn malformed_vui_keeps_sequence_metadata() {
	// This bit damages only the VUI.
	let mut damaged = AVC_SPS.to_vec();
	damaged[4] ^= 1;
	assert!(kodecs_h264::Sps::parse(&damaged, damaged.len()).is_err());
	let metadata = kodecs_h264::SpsMetadata::parse(&damaged, damaged.len()).unwrap();
	assert!(metadata.vui.is_err());
	let sets = ParameterSets::from_nals(Codec::H264, [&damaged[..]]).unwrap();
	assert_eq!(sets.sequence(), Ok((16, Range::Video)));
}

/// A High-family AVC SPS for 16x16 pictures whose VUI is cut short.
fn damaged_high_sps(profile: u8, chroma: u32, luma_minus8: u32, chroma_minus8: u32) -> Vec<u8> {
	let code = |value: u32| {
		let text = format!("{:b}", value + 1);
		"0".repeat(text.len() - 1) + &text
	};
	let mut bits = [
		// The SPS ID and format, with no bypass or scaling matrix.
		&[0, chroma, luma_minus8, chroma_minus8].map(code).concat(),
		"00",
		// The frame number width, picture order count type 2, one reference, and no gaps.
		&[0, 2, 1].map(code).concat(),
		"0",
		// One macroblock each way.
		&[0, 0].map(code).concat(),
		// Frames only, 8x8 inference, no cropping, a VUI that ends at once, then the stop bit.
		"11011",
	]
	.concat();
	while !bits.len().is_multiple_of(8) {
		bits.push('0');
	}
	let bytes = bits.as_bytes().chunks(8);
	let bytes = bytes.map(|byte| byte.iter().fold(0, |n, bit| n << 1 | (bit - b'0')));
	[0x67, profile, 0, 10].into_iter().chain(bytes).collect()
}

#[test]
fn malformed_vui_still_requires_8_bit_420() {
	for (profile, chroma, luma, chroma_depth, supported) in [
		(100, 1, 0, 0, true),
		(100, 0, 0, 0, false),
		(110, 1, 0, 0, true),
		(110, 1, 2, 2, false),
		(110, 1, 2, 0, false),
		(110, 1, 0, 2, false),
		(122, 1, 0, 0, true),
		(122, 2, 0, 0, false),
		(122, 2, 2, 2, false),
	] {
		let sps = damaged_high_sps(profile, chroma, luma, chroma_depth);
		let metadata = kodecs_h264::SpsMetadata::parse(&sps, sps.len()).unwrap();
		assert!(metadata.vui.is_err());
		assert_eq!((metadata.width, metadata.height), (16, 16));
		let expected = if supported {
			Ok((16, Range::Video))
		} else {
			Err(Error::Bitstream("expected 8-bit AVC 4:2:0"))
		};
		let sets = ParameterSets::from_nals(Codec::H264, [&sps[..]]).unwrap();
		assert_eq!(sets.sequence(), expected, "profile {profile}");
	}
}

#[test]
fn malformed_hevc_vui_keeps_sequence_metadata() {
	// This bit damages only the VUI.
	let mut damaged = HEVC_SPS.to_vec();
	damaged[27] ^= 1 << 4;
	let nalu = kodecs_h265::Nalu::new(&damaged, damaged.len()).unwrap();
	assert!(kodecs_h265::Sps::parse(&nalu).is_err());
	let metadata = kodecs_h265::SpsMetadata::parse(&nalu).unwrap();
	assert!(metadata.vui.is_err());
	let sets = ParameterSets::from_nals(Codec::H265, [&damaged[..]]).unwrap();
	assert_eq!(sets.sequence(), Ok((2, Range::Video)));
}

#[test]
fn bounded_reorder_matches_stable_sort() {
	let mut order = order::Order::new();
	let input = [0, 4, 2, 1, 3, 6, 5, 9, 7, 8, 9, 12, 10, 11];
	let mut expected = Vec::new();
	let mut actual = Vec::new();
	for (id, pts) in input.into_iter().enumerate() {
		expected.push((pts, id));
		actual.extend(order.push(pts, (pts, id), 2));
		assert_eq!(actual.len(), (id + 1).saturating_sub(2));
	}
	actual.extend(order.finish());
	expected.sort_by_key(|&(pts, _)| pts);
	assert_eq!(actual, expected);
	let mut order = order::Order::new();
	assert!(order.push(2, 2, 1).is_empty());
	assert_eq!(order.push(3, 3, 0), [2, 3]);
	// A late picture leaves at once and disturbs nothing held.
	assert_eq!(order.push(5, 5, 2), []);
	assert_eq!(order.push(1, 1, 2), [1]);
	assert_eq!(order.push(4, 4, 1), [4]);
	assert_eq!(order.finish(), [5]);
	let mut order = order::Order::new();
	assert_eq!(api::submitted(None, 0, true), (0, false));
	assert_eq!(order.push(100, 100, 0), [100]);
	assert_eq!(api::submitted(Some(100), 100, true), (100, false));
	assert_eq!(api::submitted(Some(100), 99, true), (99, true));
	assert_eq!(order.restart(), []);
	assert_eq!(order.push(0, 0, 0), [0]);
}

#[test]
fn restarts_before_any_picture_is_released() {
	let mut order = order::Order::new();
	// Two pictures within a reorder depth of four, so none has left yet.
	assert_eq!(order.push(100, 100, 4), []);
	assert_eq!(order.push(101, 101, 4), []);
	assert_eq!(api::submitted(Some(101), 102, true), (102, false));
	// A random access picture follows every earlier picture, the last one held included.
	assert_eq!(api::submitted(Some(101), 100, true), (100, true));
	assert_eq!(api::submitted(Some(101), 0, true), (0, true));
	assert_eq!(order.restart(), [100, 101]);
	assert_eq!(api::submitted(None, 0, true), (0, false));
	assert_eq!(order.push(0, 0, 0), [0]);
}

#[test]
fn unwind_safe() {
	fn check<T: std::panic::RefUnwindSafe + Send + Sync>() {}
	check::<ParameterSets>();
	check::<AccessUnit>();
	check::<EncodedFrame>();
	check::<Config>();
	check::<Applied>();
	check::<Error>();
}
