use super::*;

#[test]
fn validates_config_and_qp_bounds() {
	assert_eq!(
		Config::new(Profile::H264High, 15, 16, (30, 1), 1000),
		Err(Error::Dimensions)
	);
	let mut config = Config::new(Profile::H264High, 16, 16, (30, 1), 1000).unwrap();
	config.rate.max_qp = Some(52);
	assert_eq!(config.validate(), Err(Error::Quantizer));
}

#[test]
fn resolve_reports_qp_support_and_limits() {
	let config = Config::new(Profile::H264High, 16, 16, (30, 1), 800_000).unwrap();
	let applied = config.resolve(true, true).unwrap();
	assert_eq!(applied.rate.min_qp, Some(25));
	let limits = applied.limits().unwrap();
	assert_eq!(limits[1], (100_000.0, 1.0));
	assert!((limits[0].1 - 1.0 / 6.0).abs() < 1e-9);
}

#[test]
fn framing_round_trips_avc_and_hevc() {
	let avc = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 0x83, 0, 0, 0, 1, 0x65, 4];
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
	let error = EncodedFrame::from_sample(&ParameterSets::new(Codec::H264), &[0, 0, 0, 4, 1], 4).unwrap_err();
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
		0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 0x82, 0, 0, 1, 0x0e, 3, 0, 0, 1, 0x65, 4,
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
	assert!(rasl.has_picture && !rasl.keyframe && rasl.rasl);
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
	let mut state = framing::Rasl::default();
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
		assert!(!state.skips(unit, restart));
		assert_eq!(state.skips(&rasl, false), expected);
		assert!(!state.skips(&delta, false));
	}
	for ending in [&last, &end] {
		assert!(!state.skips(ending, false));
		assert!(!state.skips(&cra, false));
		assert!(state.skips(&rasl, false));
		assert!(!state.skips(&cra, false));
		assert!(!state.skips(&rasl, false));
	}
}

#[test]
fn keeps_a_pps_for_each_id() {
	for (codec, sps, first, second, replaced) in [
		(
			Codec::H264,
			&[0x67, 1][..],
			&[0x68, 0x80][..],
			&[0x68, 0x40][..],
			&[0x68, 0x41][..],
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
			// The stop bit directly after the code keeps the last byte nonzero.
			let bits = ((id + 1) << 1 | 1) << (30 - 2 * zeros);
			let len = (2 * zeros as usize + 2).div_ceil(8);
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
	let key = EncodedFrame::from_sample(&sets, &[3, 0x26, 1, 5], 1).unwrap();
	assert!(key.data.ends_with(&[0, 0, 0, 1, 78, 1, 0x89, 0, 0, 0, 1, 0x26, 1, 5]));
	let delta = EncodedFrame::from_sample(&sets, &[3, 2, 1, 5], 1).unwrap();
	assert_eq!(delta.data, [0, 0, 0, 1, 2, 1, 5]);
}

#[test]
fn accepts_an_idr_with_a_second_p_field() {
	let unit = AccessUnit::parse(Codec::H264, &[0, 0, 1, 0x65, 1, 0, 0, 1, 0x41, 2]).unwrap();
	assert!(unit.keyframe);
	assert_eq!(unit.sample, [0, 0, 0, 2, 0x65, 1, 0, 0, 0, 2, 0x41, 2]);
}

#[test]
fn invalid_sizes_rates_and_quantizers() {
	let new = |w, h, fps, bps| Config::new(Profile::H265Main, w, h, fps, bps);
	for (w, h) in [(0, 2), (2, 0), (1, 2), (2, 1), (1 << 31, 2), (2, 1 << 31)] {
		assert_eq!(new(w, h, (30, 1), 1), Err(Error::Dimensions));
	}
	for fps in [(0, 1), (1, 0), (1 << 31, 1)] {
		assert_eq!(new(2, 2, fps, 1), Err(Error::FrameRate));
	}
	for rate in [0, 1 << 31] {
		assert_eq!(new(2, 2, (30, 1), rate), Err(Error::Bitrate));
	}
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
		let mut cfg = Config::new(profile, 320, 240, (30000, 1001), 240_000).unwrap();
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
	for (codec, sets, sei, idr, delta) in [
		(
			Codec::H264,
			vec![&[0x67, 1][..], &[0x68, 0x81]],
			&[6, 128][..],
			&[0x65, 1][..],
			&[0x41, 2][..],
		),
		(
			Codec::H265,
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
			for n in headers.iter().copied().chain([sei, nal, nal]) {
				expected.extend_from_slice(&[0, 0, 0, 1]);
				expected.extend_from_slice(n);
			}
			for width in [1, 2, 4] {
				let mut sample = Vec::new();
				for n in [sei, nal, nal] {
					sample.extend_from_slice(&(n.len() as u32).to_be_bytes()[4 - width..]);
					sample.extend_from_slice(n);
				}
				let encoded = EncodedFrame::from_sample(&parameters, &sample, width).unwrap();
				assert_eq!(encoded.keyframe, key);
				assert_eq!(encoded.data, expected);
				let parsed = AccessUnit::parse(codec, &encoded.data).unwrap();
				assert_eq!(parsed.keyframe, key);
				assert!(parsed.has_picture);
				assert_eq!(parsed.parameters.ordered().is_ok(), key);
				assert_eq!(
					EncodedFrame::from_sample(&parameters, &parsed.sample, 4).unwrap(),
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
			EncodedFrame::from_sample(&empty, &sample[..end], 4).is_ok(),
			end == 6 || end == sample.len()
		);
	}
	for width in [0, 3, 5, usize::MAX] {
		assert!(EncodedFrame::from_sample(&empty, &sample, width).is_err());
	}
	for tail in [
		&[0, 0, 0, 0][..],
		&[255; 4],
		&[0, 0, 0, 2, 0x81, 1],
		&[0, 0, 0, 2, 0x67, 1],
	] {
		let mut data = sample.to_vec();
		data.extend_from_slice(tail);
		assert!(EncodedFrame::from_sample(&empty, &data, 4).is_err());
	}
	assert!(EncodedFrame::from_sample(&empty, &[2, 0x65, 1], 1).is_err());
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
	// AVC Baseline from kodecs-h264's crate example and a two-frame HEVC
	// B-pyramid from moq-video's presentation-order fixtures.
	let avc = [
		0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xf0, 0x3c, 0x48, 0x99, 0x20,
	];
	let hevc = [
		0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x3c, 0xa0, 0x20, 0x81, 5, 0x96, 0x56, 0x59, 0x24,
		0xca, 0xf0, 0x16, 0x80, 0x80, 0, 0, 3, 0, 0x80, 0, 0, 0x0c, 0xb0, 0x0a, 0x48, 0x2f, 0, 7, 0xa1, 0x20, 0, 0xf4,
		0x24, 0x40,
	];
	for (codec, nal, depth) in [(Codec::H264, &avc[..], 0), (Codec::H265, &hevc[..], 2)] {
		assert_eq!(
			ParameterSets::from_nals(codec, [nal]).unwrap().sequence().unwrap(),
			(depth, Range::Video)
		);
	}
}

#[test]
fn malformed_vui_keeps_sequence_metadata() {
	let avc = [
		0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0, 0, 3, 0, 4, 0, 0, 3, 0, 0xf0, 0x3c, 0x48, 0x99, 0x20,
	];
	for byte in 1..avc.len() {
		for bit in 0..8 {
			let mut damaged = avc;
			damaged[byte] ^= 1 << bit;
			let strict = kodecs_h264::Sps::parse(&damaged, damaged.len());
			let metadata = kodecs_h264::SpsMetadata::parse(&damaged, damaged.len());
			if strict.is_err() && metadata.as_ref().is_ok_and(|m| m.vui.is_err()) {
				assert_eq!(
					ParameterSets::from_nals(Codec::H264, [&damaged[..]])
						.unwrap()
						.sequence(),
					Ok((16, Range::Video))
				);
				return;
			}
		}
	}
	panic!("fixture has no single-bit malformed-VUI mutation");
}

#[test]
fn malformed_hevc_vui_keeps_sequence_metadata() {
	let hevc = [
		0x42, 1, 1, 1, 0x60, 0, 0, 3, 0, 0x90, 0, 0, 3, 0, 0, 3, 0, 0x3c, 0xa0, 0x20, 0x81, 5, 0x96, 0x56, 0x59, 0x24,
		0xca, 0xf0, 0x16, 0x80, 0x80, 0, 0, 3, 0, 0x80, 0, 0, 0x0c, 0xb0, 0x0a, 0x48, 0x2f, 0, 7, 0xa1, 0x20, 0, 0xf4,
		0x24, 0x40,
	];
	for byte in 2..hevc.len() {
		for bit in 0..8 {
			let mut damaged = hevc;
			damaged[byte] ^= 1 << bit;
			let nalu = kodecs_h265::Nalu::new(&damaged, damaged.len());
			let Ok(nalu) = nalu else { continue };
			let strict = kodecs_h265::Sps::parse(&nalu);
			let metadata = kodecs_h265::SpsMetadata::parse(&nalu);
			if strict.is_err() && metadata.as_ref().is_ok_and(|m| m.vui.is_err()) {
				assert_eq!(
					ParameterSets::from_nals(Codec::H265, [&damaged[..]])
						.unwrap()
						.sequence(),
					Ok((2, Range::Video))
				);
				return;
			}
		}
	}
	panic!("fixture has no single-bit malformed-VUI mutation");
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
	assert_eq!(order.push(100, 100, 0), [100]);
	assert_eq!(order.restart_if_earlier(100), None);
	assert_eq!(order.restart_if_earlier(0), Some(vec![]));
	assert_eq!(order.push(0, 0, 0), [0]);
}
