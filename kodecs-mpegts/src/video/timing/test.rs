use super::*;
use std::sync::Arc;

use bytes::Bytes;

/// A time before the media clock's zero is refused, even one under a microsecond that integer
/// division would truncate to 0.
#[test]
fn inferred_clock_refuses_a_negative_time() {
	let mut clock = Clock::default();
	let rate = Rate::new(1, 1_000_000_000);
	clock.stamp(Some(Timestamp::Ticks(0)), 1, rate, true, false).unwrap();
	assert!(clock.stamp(None, 0, rate, false, false).is_err());
	assert_eq!(clock.stamp(None, 2, rate, false, false).unwrap().micros(), 0);
}

/// The VUI requires both terms positive, so a zero signals no clock rather than dividing by it.
#[test]
fn a_zero_vui_term_signals_no_clock() {
	assert!(Rate::new(0, 90_000).is_none());
	assert!(Rate::new(1, 0).is_none());
	assert!(Rate::new(1, 90_000).is_some());
}

#[test]
fn inferred_clock_rounds_only_after_combining_anchor_and_signed_poc_distance() {
	let mut clock = Clock::default();
	let rate = Rate::new(1001, 60_000);
	let anchor = Timestamp::Ticks(123_123);
	clock.stamp(Some(anchor), 6, rate, true, false).unwrap();
	for poc in [2, 7, 12, 60_006] {
		let got = clock.stamp(None, poc, rate, false, false).unwrap();
		let expected = (123_123i128 * 2 + (i128::from(poc) - 6) * 3003) * 1_000_000 / 180_000;
		assert_eq!(got.micros(), expected as u128);
	}
	assert!(matches!(
		clock.stamp(None, 0, rate, true, false),
		Err(Error::MissingTimestampAnchor)
	));
	assert!(matches!(
		clock.stamp(None, 1, None, false, false),
		Err(Error::MissingTimestampAnchor)
	));
}

// libx264's Constrained Baseline 64x64 stream: its SPS, PPS, and the start of its IDR slice.
const SPS: [u8; 23] = [
	0x67, 0x42, 0xc0, 0x0a, 0xd9, 0x04, 0x26, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0,
	0x3c, 0x48, 0x99, 0x20,
];
const PPS: [u8; 5] = [0x68, 0xcb, 0x83, 0xcb, 0x20];
const IDR: [u8; 12] = [0x65, 0x88, 0x84, 0x1d, 0xf1, 0x08, 0x8a, 0xb8, 0x30, 0x21, 0x69, 0xc0];

fn annexb(nals: &[&[u8]]) -> Vec<u8> {
	nals.iter().flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat()).collect()
}

fn unit(nals: &[&[u8]]) -> Unit {
	Unit {
		data: annexb(nals).into(),
		pts: Some(Timestamp::Micros(0)),
		reorder: None,
		end_sequence: false,
		_retained: super::super::Retained::new(Arc::default()),
	}
}

/// Only parameter sets and slices reach the AVC parser, so an SEI with a damaged header
/// costs no access unit its clock.
#[test]
fn avc_skips_a_damaged_sei() {
	// An SEI setting forbidden_zero_bit.
	let mut clock = Clock::default();
	clock
		.avc(&unit(&[&SPS, &PPS, &[0x86, 0x05], &IDR]), std::iter::empty())
		.unwrap();
	clock.commit();
	assert!(clock.avc_sets.committed.is_some(), "the damaged SEI dropped the parser");
}

#[test]
fn avc_missing_parameter_sets_are_typed_video_timing_errors() {
	let mut unit = unit(&[&IDR]);
	unit.pts = None;
	let mut clock = Clock::default();
	let error = clock.avc(&unit, std::iter::empty()).unwrap_err();
	assert!(matches!(
		error,
		Error::VideoTiming {
			kind: VideoTimingKind::ParameterSet,
			..
		}
	));
	clock.commit();
	assert!(
		clock.avc_sets.committed.is_some(),
		"a missing PPS keeps intact parser state"
	);
}

/// A retained set the parser refuses, here a PPS the splitter kept after reading only its id,
/// is parsed once per snapshot, not once per picture, and new retained sets are still taken.
#[test]
fn avc_bootstrap_parses_each_retained_snapshot_once() {
	// pic_parameter_set_id 1, cut short after its first flags.
	const TRUNCATED: [u8; 2] = [0x68, 0x4e];
	let bad = [
		Bytes::from_static(&SPS),
		Bytes::from_static(&PPS),
		Bytes::from_static(&TRUNCATED),
	];
	let mut clock = Clock::default();
	clock
		.avc(&unit(&[&SPS, &PPS, &TRUNCATED, &IDR]), std::iter::empty())
		.unwrap();
	clock.commit();
	assert!(clock.avc_sets.committed.is_none(), "the truncated PPS is refused");
	let mut offered = 0;
	for _ in 0..4 {
		if clock.bootstrap(1) {
			offered += 1;
			clock.avc(&unit(&[&IDR]), bad.iter()).unwrap();
			clock.commit();
		}
	}
	assert_eq!(offered, 1);
	assert!(clock.avc_sets.committed.is_none());

	assert!(clock.bootstrap(2));
	clock.avc(&unit(&[&IDR]), bad[..2].iter()).unwrap();
	clock.commit();
	assert!(clock.avc_sets.committed.is_some());
	assert!(!clock.bootstrap(2 + 1), "a primed clock needs no sets");
}

/// Sets from an access unit the caller refuses leave the clock with those it had, whether that unit
/// replaced, broke or dropped them.
#[test]
fn avc_parameter_sets_wait_for_commit() {
	let ids = |clock: &Clock| {
		let ctx = clock.avc_sets.committed.as_ref()?;
		Some((ctx.sps(0).is_some(), ctx.pps(0).is_some()))
	};
	let mut clock = Clock::default();
	clock.avc(&unit(&[&SPS, &PPS, &IDR]), std::iter::empty()).unwrap();
	assert_eq!(ids(&clock), None, "nothing is stored before the commit");
	// The next access unit replaces what the refused one staged.
	clock.avc(&unit(&[&SPS, &IDR]), std::iter::empty()).unwrap();
	clock.commit();
	assert_eq!(ids(&clock), Some((true, false)));
	clock.avc(&unit(&[&PPS, &IDR]), std::iter::empty()).unwrap();
	clock.commit();
	assert_eq!(ids(&clock), Some((true, true)));

	// A PPS cut short, which evicts the stored one of its id and drops the parser.
	clock.avc(&unit(&[&PPS[..2], &IDR]), std::iter::empty()).unwrap();
	assert_eq!(ids(&clock), Some((true, true)));
	// A unit without parameter sets stages nothing over them.
	clock.avc(&unit(&[&IDR]), std::iter::empty()).unwrap();
	clock.commit();
	assert_eq!(ids(&clock), Some((true, true)));
	clock.avc(&unit(&[&PPS[..2], &IDR]), std::iter::empty()).unwrap();
	clock.commit();
	assert_eq!(ids(&clock), None);
}

/// Whatever is committed and refused in between, both parsers end up with the sets of one that
/// parsed only the committed access units.
#[test]
fn avc_sets_match_a_parser_of_the_committed_units() {
	// The PPS again with another init QP, under the same id.
	let mut other = PPS;
	other[2] ^= 0x08;
	let units: [&[&[u8]]; 5] = [&[&SPS], &[&PPS], &[&other], &[&SPS, &other, &PPS], &[]];
	let held = |parser: &kodecs_h264::Parser| (parser.sps(0).cloned(), parser.pps(0).cloned());
	for plan in (0..10u32.pow(4)).step_by(if cfg!(miri) { 1237 } else { 1 }) {
		let mut clock = Clock::default();
		let mut expected = kodecs_h264::Parser::new(STAGING_BYTES_MAX);
		for step in 0..4 {
			let pick = plan / 10u32.pow(step) % 10;
			let sets = units[pick as usize / 2];
			clock.avc(&unit(&[sets, &[&IDR]].concat()), std::iter::empty()).unwrap();
			if pick % 2 == 0 {
				// A refused set drops every one, and a PPS ahead of its SPS is refused.
				let mut refused = false;
				for set in sets {
					refused |= expected.parse(set).is_err();
				}
				if refused {
					expected = kodecs_h264::Parser::new(STAGING_BYTES_MAX);
				}
				clock.commit();
			}
			let empty = kodecs_h264::Parser::new(0);
			let committed = clock.avc_sets.committed.as_ref().unwrap_or(&empty);
			assert_eq!(held(committed), held(&expected), "plan {plan} step {step}");
			if let Some(next) = clock
				.avc_sets
				.next
				.as_ref()
				.filter(|_| clock.avc_sets.staged.is_empty())
			{
				assert!(clock.avc_sets.committed.is_none() || held(next) == held(&expected));
			}
		}
	}
}

/// Retained sets a refused access unit took are offered again, or no later picture could be timed.
#[test]
fn a_refused_bootstrap_is_offered_again() {
	let retained = [Bytes::from_static(&SPS), Bytes::from_static(&PPS)];
	let mut untimed = unit(&[&IDR]);
	untimed.pts = None;
	for reset in [false, true] {
		let mut clock = Clock::default();
		assert!(clock.bootstrap(1));
		assert!(matches!(
			clock.avc(&untimed, retained.iter()),
			Err(Error::MissingTimestampAnchor)
		));
		if reset {
			clock.reset();
		}
		assert!(clock.bootstrap(1));
		clock.avc(&unit(&[&IDR]), retained.iter()).unwrap();
		clock.commit();
		assert!(!clock.bootstrap(1));
		assert!(clock.avc_sets.committed.is_some_and(|ctx| ctx.pps(0).is_some()));
	}
}

/// The parser's budget is the staging budget an access unit already came out of.
#[test]
fn avc_bounds_a_nal_by_the_staging_budget() {
	let mut clock = Clock::default();
	clock.avc(&unit(&[&IDR]), std::iter::empty()).unwrap();
	clock.commit();
	assert_eq!(clock.avc_sets.committed.unwrap().max_nal_bytes(), STAGING_BYTES_MAX);
}

#[test]
#[cfg_attr(miri, ignore = "it interprets every byte of the staging budget")]
fn annex_b_splits_a_nal_up_to_the_staging_budget() {
	let data = |len: usize| [&[0, 0, 1][..], &vec![0x65; len]].concat();
	assert_eq!(nals(&data(STAGING_BYTES_MAX)).unwrap().len(), 1);
	assert!(nals(&data(STAGING_BYTES_MAX + 1)).is_err());
}

#[test]
fn hevc_times_only_a_first_slice_segment() {
	// An x265 200x130 IDR in two slices: its parameter sets and each slice's header and first bytes.
	const VPS: &str = "40010c01ffff01600000030090000003000003003c959009";
	const SPS: &str =
		"42010101600000030090000003000003003ca01920227c996564b932bc05a020000003002000000303cc0192cdc003d08000f42440";
	const PPS: &str = "4401c173d109";
	const FIRST: &str = "2801af08215d24c2e22387bd390c";
	const SECOND: &str = "2801273c20c545a614f2e3ccfffb5b87";
	let hex = |s: &str| -> Vec<u8> {
		(0..s.len())
			.step_by(2)
			.map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
			.collect()
	};
	let mut ctx = kodecs_h265::Parser::new(usize::MAX);
	ctx.parse_vps(&kodecs_h265::Nalu::new(&hex(VPS), usize::MAX).unwrap())
		.unwrap();
	ctx.parse_sps(&kodecs_h265::Nalu::new(&hex(SPS), usize::MAX).unwrap())
		.unwrap();
	ctx.parse_pps(&kodecs_h265::Nalu::new(&hex(PPS), usize::MAX).unwrap())
		.unwrap();

	let first = hex(FIRST);
	assert_eq!(
		hevc_picture(&mut ctx, &kodecs_h265::Nalu::new(&first, usize::MAX).unwrap())
			.unwrap()
			.0
			.pic_order_cnt_lsb,
		0
	);

	// The second slice parses, but carries a POC only by inheritance from the first.
	let second = hex(SECOND);
	assert!(
		ctx.parse_slice(&kodecs_h265::Nalu::new(&second, usize::MAX).unwrap())
			.is_ok()
	);
	assert!(hevc_picture(&mut ctx, &kodecs_h265::Nalu::new(&second, usize::MAX).unwrap()).is_err());

	// Neither an SEI with an invalid header (nuh_temporal_id_plus1 0) nor a truncated PPS of
	// an id the picture does not use costs it its POC.
	let mut data = Vec::new();
	for nal in [
		hex(VPS),
		hex(SPS),
		hex(PPS),
		vec![0x4e, 0x00, 0x05],
		vec![0x44, 0x01, 0x50],
		first,
	] {
		data.extend_from_slice(&[0, 0, 0, 1]);
		data.extend_from_slice(&nal);
	}
	let unit = Unit {
		data: data.into(),
		pts: Some(Timestamp::Micros(0)),
		reorder: None,
		end_sequence: false,
		_retained: super::super::Retained::new(Arc::default()),
	};
	let mut clock = Clock::default();
	clock.hevc(&unit, std::iter::empty()).unwrap();
	assert!(clock.hevc.is_some());
}

/// PPSs whose SPS never comes outlive their access units, so together they stay within the staging budget.
#[test]
fn hevc_bounds_waiting_pps() {
	const BYTES: usize = 9 << 20;
	// PPSs 1 and 2 of SPS 0.
	let pps = |first: u8| {
		let mut nal = vec![0xff; BYTES];
		nal[..3].copy_from_slice(&[0x44, 0x01, first]);
		nal
	};
	let mut clock = Clock::default();
	let unit = Unit {
		data: [&[0, 0, 0, 1], pps(0x5f).as_slice()].concat().into(),
		pts: Some(Timestamp::Micros(0)),
		reorder: None,
		end_sequence: false,
		_retained: super::super::Retained::new(Arc::default()),
	};
	clock.hevc(&unit, std::iter::empty()).unwrap();
	clock.commit();
	let mut ctx = clock.hevc_ctx.expect("the parser outlives the unit");
	let second = pps(0x7f);
	let second = kodecs_h265::Nalu::new(&second, usize::MAX).unwrap();
	assert_eq!(ctx.parse_pps(&second), Err(kodecs_h265::ParseError::Budget));
}

#[test]
fn mmco5_reanchors_the_next_picture_at_zero_in_microseconds() {
	let mut clock = Clock::default();
	let rate = Rate::new(1, 50);
	clock
		.stamp(Some(Timestamp::Ticks(90_000)), 8, rate, true, false)
		.unwrap();
	assert_eq!(
		clock.stamp(None, 10, rate, false, true).unwrap(),
		Timestamp::Micros(1_040_000)
	);
	assert_eq!(
		clock.stamp(None, -1, rate, false, false).unwrap(),
		Timestamp::Micros(1_020_000)
	);
	assert!(matches!(
		clock.stamp(None, 1, Rate::new(1, 25), false, false),
		Err(Error::MissingTimestampAnchor)
	));
}

proptest::proptest! {
	// Cross-check both anchor scales in a common time base of 9 MHz.
	// The 32-bit VUI fields and POC range keep the oracle within i128.
	#[test]
	fn picture_time_matches_the_rational_clock(
		ticks in proptest::bool::ANY,
		value in 0..=u64::MAX,
		poc in i32::MIN..=i32::MAX,
		step in 1..=u32::MAX,
		hz in 1..=u32::MAX,
	) {
		let mut clock = Clock::default();
		let rate = Rate::new(u64::from(step), hz);
		let pts = if ticks { Timestamp::Ticks(value) } else { Timestamp::Micros(value) };
		let base = i128::from(value) * if ticks { 100 } else { 9 };
		let time = (base * i128::from(hz) + i128::from(poc) * i128::from(step) * 9_000_000)
			.div_euclid(9 * i128::from(hz));
		proptest::prop_assert_eq!(clock.stamp(Some(pts), 0, rate, true, false).unwrap(), pts);
		let result = clock.stamp(None, i64::from(poc), rate, false, false);
		match u64::try_from(time) {
			Ok(micros) => proptest::prop_assert_eq!(result.unwrap(), Timestamp::Micros(micros)),
			Err(_) => proptest::prop_assert!(matches!(result, Err(Error::Malformed(_)))),
		}
	}
}

#[test]
fn hevc_timing_failures_keep_their_public_kind_and_an_explicit_pts_wins() {
	for (nal, expected) in [
		(&[0x46, 1, 0x50][..], VideoTimingKind::MissingPicture),
		(&[0x26, 9, 0x80], VideoTimingKind::UnsupportedMultilayer),
		(&[0x26, 0, 0x80], VideoTimingKind::SliceHeader),
		(&[0x42, 0, 0x80], VideoTimingKind::ParameterSet),
	] {
		let mut clock = Clock::default();
		let mut picture = unit(&[nal]);
		let time = clock.hevc(&picture, std::iter::empty()).unwrap();
		assert_eq!(Some(time), picture.pts);
		clock.commit();
		picture.pts = None;
		let error = clock.hevc(&picture, std::iter::empty()).unwrap_err();
		assert!(
			matches!(error, Error::VideoTiming { kind, .. } if kind == expected),
			"{error:?}"
		);
	}
}
