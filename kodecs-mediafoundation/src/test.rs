use super::*;
use crate::policy::{
	Crop, Interlace, Knob, Modes, Refusal, Refused, Timestamps, Write, apply, buffer_bytes, buffer_floor, check_qp,
	crop, fill, holds_picture, is_keyframe, nv12_rows, refuse_fields, retune, select_mode,
};
use std::mem::MaybeUninit;

fn nz(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

fn fps(numerator: u32, denominator: u32) -> FrameRate {
	FrameRate::new(nz(numerator), nz(denominator))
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
	refused(|c| c.framerate = fps(10_000_001, 1));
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
	assert_eq!(buffer_bytes(nz(2_400_000), fps(30, 1), nz(1)), nz(30_000));
	assert_eq!(buffer_bytes(nz(1), fps(30, 1), nz(1)), nz(1));
	assert_eq!(buffer_bytes(NonZeroU32::MAX, fps(1, u32::MAX), nz(1)), NonZeroU32::MAX);
}

#[test]
fn only_intel_needs_a_rate_buffer_floor() {
	let floor = |vendor, codec| buffer_floor(vendor, codec, nz(640), nz(480));
	let intel = Some("VEN_8086");
	assert_eq!(floor(intel, Codec::H265), nz(230_400));
	assert_eq!(floor(intel, Codec::H264), nz(2_000));
	for vendor in [None, Some("VEN_10DE"), Some("VEN_1002")] {
		for codec in [Codec::H264, Codec::H265] {
			assert_eq!(floor(vendor, codec), nz(1));
		}
	}
	assert_eq!(buffer_floor(intel, Codec::H265, nz(2), nz(2)), nz(3));
	let most = buffer_floor(intel, Codec::H265, NonZeroU32::MAX, NonZeroU32::MAX);
	assert_eq!(most, NonZeroU32::MAX);
}

#[test]
fn a_low_bitrate_keeps_the_rate_buffer_floor() {
	let (rate, floor) = (fps(30, 1), nz(230_400));
	assert_eq!(buffer_bytes(nz(200_000), rate, floor), floor);
	assert_eq!(buffer_bytes(nz(18_432_000), rate, floor), floor);
	assert_eq!(buffer_bytes(nz(18_440_000), rate, floor), nz(230_500));

	let buffer = |current, target| {
		let previous = buffer_bytes(nz(current), rate, floor);
		retune(Mode::Cbr, nz(current), nz(target), Some(previous), rate, floor)
			.iter()
			.find(|write| write.knob == Knob::Buffer)
			.map(|write| (write.previous.get(), write.value.get()))
	};
	assert_eq!(buffer(24_000_000, 200_000), Some((300_000, 230_400)));
	assert_eq!(buffer(200_000, 24_000_000), Some((230_400, 300_000)));
	assert_eq!(buffer(200_000, 4_000_000), None, "the buffer stays at the floor");
}

/// The knobs a change from 2.4 Mbps writes, checking each value and its undo.
fn retuned(mode: Mode, target: u32, buffer: Option<NonZeroU32>) -> Vec<Knob> {
	let writes = retune(mode, nz(2_400_000), nz(target), buffer, fps(30, 1), nz(1));
	for write in writes.iter() {
		let expected = match write.knob {
			Knob::Mean | Knob::Peak => (nz(target), nz(2_400_000)),
			Knob::Buffer => (nz(target / 80), buffer.unwrap()),
		};
		assert_eq!((write.value, write.previous), expected, "{write:?}");
	}
	writes.iter().map(|write| write.knob).collect()
}

#[test]
fn retuning_keeps_the_mean_under_the_peak_and_the_buffer_ample() {
	use Knob::{Buffer, Mean, Peak};
	let buffer = Some(nz(30_000));
	let vbr = Mode::PeakConstrainedVbr;
	assert_eq!(retuned(vbr, 4_000_000, buffer), [Buffer, Peak, Mean]);
	assert_eq!(retuned(vbr, 800_000, buffer), [Mean, Peak, Buffer]);
	assert_eq!(retuned(vbr, 4_000_000, None), [Peak, Mean]);
	assert_eq!(retuned(vbr, 800_000, None), [Mean, Peak]);
	assert_eq!(retuned(Mode::Cbr, 4_000_000, buffer), [Buffer, Mean]);
	assert_eq!(retuned(Mode::Cbr, 800_000, buffer), [Mean, Buffer]);
	for target in [4_000_000, 800_000] {
		assert_eq!(retuned(Mode::Cbr, target, None), [Mean]);
	}
	for mode in [vbr, Mode::Cbr] {
		assert_eq!(retuned(mode, 2_400_000, buffer), []);
	}
}

#[test]
fn a_fixed_buffer_limits_the_bitrate() {
	let bytes = buffer_bytes(nz(400_000), fps(30, 1), nz(1));
	assert!(holds_picture(bytes, nz(1_200_000), fps(30, 1)));
	assert!(!holds_picture(bytes, nz(1_200_001), fps(30, 1)));
	assert!(!holds_picture(bytes, nz(1_200_000), fps(30_000, 1001)));
	assert!(!holds_picture(NonZeroU32::MAX, NonZeroU32::MAX, fps(1, u32::MAX)));
}

/// What came of a retune, and every call it made.
type Played = (Result<(), Refused<usize>>, Vec<(Knob, NonZeroU32)>);

/// Play `writes` against an MFT that refuses the calls numbered in `refuse`.
fn play(writes: &[Write], refuse: &[usize], refusal: fn(usize) -> Refusal<usize>) -> Played {
	let mut calls = Vec::new();
	let outcome = apply(writes, |knob, value| {
		let call = calls.len();
		calls.push((knob, value));
		if refuse.contains(&call) {
			Err(refusal(call))
		} else {
			Ok(())
		}
	});
	(outcome, calls)
}

#[test]
fn a_refused_retune_is_undone_newest_first() {
	for (mode, target) in [
		(Mode::PeakConstrainedVbr, 4_000_000),
		(Mode::PeakConstrainedVbr, 800_000),
		(Mode::Cbr, 800_000),
	] {
		let writes = retune(mode, nz(2_400_000), nz(target), Some(nz(30_000)), fps(30, 1), nz(1));
		let made: Vec<_> = writes.iter().map(|write| (write.knob, write.value)).collect();
		assert_eq!(play(&writes, &[], Refusal::Unchanged), (Ok(()), made.clone()));
		for error in 0..writes.len() {
			// A write that may have landed is undone along with those before it.
			for (refusal, landed) in [
				(Refusal::Unchanged as fn(usize) -> _, error),
				(Refusal::Unknown, error + 1),
			] {
				let undone = writes[..landed].iter().rev().map(|write| (write.knob, write.previous));
				let calls: Vec<_> = made[..=error].iter().copied().chain(undone).collect();
				let restored = Err(Refused { error, restored: true });
				assert_eq!(play(&writes, &[error], refusal), (restored, calls.clone()));
				// An undo can be refused too, and the first error still wins.
				for undo in error + 1..calls.len() {
					let stuck = Err(Refused { error, restored: false });
					assert_eq!(play(&writes, &[error, undo], refusal), (stuck, calls[..=undo].to_vec()));
				}
			}
		}
	}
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
fn keyframes_survive_any_zeros_around_units() {
	for (codec, idr, other) in [
		(Codec::H264, &[0x65, 3][..], &[0x41, 3][..]),
		(Codec::H265, &[0x26, 1, 9], &[0x02, 1, 9]),
	] {
		for zeros in 2..8 {
			let start = [&vec![0; zeros][..], &[1]].concat();
			let unit = |slice: &[u8]| [&start, slice, &[0, 0, 0]].concat();
			assert_eq!(is_keyframe(codec, &unit(idr)), Ok(true), "{zeros} zeros");
			assert_eq!(is_keyframe(codec, &unit(other)), Ok(false), "{zeros} zeros");
			assert_eq!(is_keyframe(codec, &[unit(other), unit(idr)].concat()), Ok(true));
			let garbage = [&[9], &unit(idr)[..]].concat();
			assert!(is_keyframe(codec, &garbage).is_err(), "bytes before a start code");
		}
	}
}

#[test]
fn damaged_h265_headers_are_refused() {
	let refused = |bytes: &[u8]| {
		assert!(is_keyframe(Codec::H265, bytes).is_err(), "{bytes:?}");
		// A good slice beside it changes nothing.
		assert!(is_keyframe(Codec::H265, &[&[0, 0, 1, 0x26, 1, 9], bytes].concat()).is_err());
	};
	refused(&[0, 0, 1, 0x26]);
	refused(&[0, 0, 1, 0x26, 0]);
	refused(&[0, 0, 1, 0x26, 0x08, 9]); // No temporal ID.
	refused(&[0, 0, 1, 0x26, 0x09, 9]); // Layer 1.
	refused(&[0, 0, 1, 0x27, 0x01, 9]); // Layer 32.
	refused(&[0, 0, 1, 0xa6, 0x01, 9]); // The forbidden bit.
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
	assert_eq!(
		nv12_rows(frame).collect::<Vec<_>>().concat(),
		[0, 1, 4, 5, 8, 9, 12, 13, 16, 17, 20, 21]
	);

	frame.data = &data[..21];
	assert!(frame.validate().is_err());
	(frame.data, frame.stride) = (&data, 1);
	assert!(frame.validate().is_err());
	frame.stride = usize::MAX;
	assert!(frame.validate().is_err());
}

/// Split every short input every way in three, over buffers of every size around it.
#[test]
#[expect(unsafe_code, reason = "only unsafe code can read what `fill` initialized")]
fn filling_initializes_every_byte_or_fails() {
	let data = [1, 2, 3, 4, 5, 6];
	for len in 0..=data.len() {
		for (a, b) in (0..=len).flat_map(|b| (0..=b).map(move |a| (a, b))) {
			for size in 0..=data.len() + 1 {
				let mut out = vec![MaybeUninit::uninit(); size];
				let filled = fill(&mut out, [&data[..a], &data[a..b], &data[b..len]]);
				assert_eq!(filled.is_ok(), size == len, "{size} bytes from {a}, {b}, {len}");
				if filled.is_ok() {
					// SAFETY: `fill` initialized every byte.
					let out: Vec<u8> = out.iter().map(|byte| unsafe { byte.assume_init() }).collect();
					assert_eq!(out, data[..len]);
				}
			}
		}
	}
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
	assert_eq!(whole.pack(&coded, 4).unwrap(), coded);
	let corner = crop((4, 4), Some((2, 2, 2, 2))).unwrap();
	assert_eq!(corner.pack(&coded, 4).unwrap(), [10, 11, 14, 15, 22, 23]);
	assert!(corner.pack(&coded[1..], 4).is_err());
}

#[test]
fn coded_rows_may_be_padded() {
	let padded: Vec<u8> = (0..6 * 6).collect();
	let corner = crop((4, 4), Some((2, 2, 2, 2))).unwrap();
	let expected = [14, 15, 20, 21, 32, 33];
	assert_eq!(corner.pack(&padded, 6).unwrap(), expected);
	assert_eq!(corner.pack(&padded[..34], 6).unwrap(), expected);
	assert!(corner.pack(&padded[..33], 6).is_err());
	assert!(corner.pack(&padded, 4).is_err(), "more rows than the picture has");
	assert!(corner.pack(&padded, 3).is_err(), "stride below the width");
	assert!(corner.pack(&padded, usize::MAX).is_err());

	assert_eq!(corner.stride(None), Ok(4));
	assert_eq!(corner.stride(Some(6)), Ok(6));
	assert!(corner.stride(Some((-6i32).cast_unsigned())).is_err());
}

#[test]
fn extents_never_pass_the_address_space() {
	assert_eq!(nv12_extent(4, 4, 4), Ok(24));
	assert_eq!(nv12_extent(4, 4, 6), Ok(34));
	assert!(nv12_extent(4, 4, 3).is_err());
	// Two pixels square is three rows, so two strides and a row.
	let most = (isize::MAX as usize - 2) / 2;
	assert_eq!(nv12_extent(2, 2, most), Ok(2 * most + 2));
	for stride in [most + 1, usize::MAX / 2, usize::MAX / 2 + 1, usize::MAX] {
		assert!(nv12_extent(2, 2, stride).is_err(), "{stride}");
	}
}

/// The fuzz target's checks over noise and over real streams, damaged and whole.
#[test]
fn fuzz_target_holds() {
	let mut state = 1u32;
	let mut next = || {
		state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		(state >> 24) as u8
	};
	for len in 0..if cfg!(miri) { 40 } else { 2_000 } {
		let data: Vec<u8> = (0..len % 400).map(|_| next()).collect();
		fuzz::policy(&data);
		// Mostly start codes and headers.
		let sparse: Vec<u8> = data.iter().map(|&byte| if byte < 160 { 0 } else { byte % 4 }).collect();
		fuzz::policy(&sparse);
	}
	let fields = include_bytes!("../tests/data/fields_128x32.h265");
	for len in 0..fields.len().min(200) {
		fuzz::policy(&fields[..len]);
	}
	fuzz::policy(fields);
}

#[test]
fn interlacing_comes_from_the_type_or_the_sample() {
	for (mode, expected) in [
		(None, Interlace::PerSample),
		(Some(0), Interlace::PerSample),
		(Some(2), Interlace::PerSample),
		(Some(3), Interlace::Woven),
		(Some(4), Interlace::Woven),
		(Some(7), Interlace::PerSample),
	] {
		assert_eq!(Interlace::new(mode), Ok(expected), "{mode:?}");
	}
	for (interlaced, marked) in [(None, false), (Some(0), false), (Some(1), true)] {
		for single_field in [None, Some(0)] {
			assert_eq!(Interlace::PerSample.picture(interlaced, single_field), Ok(marked));
			assert_eq!(Interlace::Woven.picture(interlaced, single_field), Ok(true));
		}
	}
}

#[test]
fn single_fields_are_refused() {
	for mode in [5, 6, 1, 8, u32::MAX] {
		assert!(
			matches!(Interlace::new(Some(mode)), Err(Error::Unsupported(_))),
			"{mode}"
		);
	}
	for interlace in [Interlace::PerSample, Interlace::Woven] {
		for interlaced in [None, Some(0), Some(1)] {
			assert!(matches!(
				interlace.picture(interlaced, Some(1)),
				Err(Error::Unsupported(_))
			));
		}
	}
}

#[test]
fn h265_field_streams_are_refused() {
	const FIELDS: &[u8] = include_bytes!("../tests/data/fields_128x32.h265");
	const PROGRESSIVE: &[u8] = &[
		0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x1e,
		0xa0, 0x10, 0x20, 0x85, 0x96, 0x56, 0x6b, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00,
		0x00, 0x03, 0x00, 0x3c, 0x10,
	];
	assert!(matches!(refuse_fields(FIELDS), Err(Error::Unsupported(_))));

	let unit = |nal: &[u8]| [&[0, 0, 0, 1], nal].concat();
	assert_eq!(refuse_fields(&unit(PROGRESSIVE)), Ok(()));
	assert_eq!(refuse_fields(&unit(&[0x02, 1, 0xd0])), Ok(()), "no SPS");
	for len in 2..PROGRESSIVE.len() - 1 {
		let cut = refuse_fields(&unit(&PROGRESSIVE[..len]));
		assert!(matches!(cut, Err(Error::Invalid(_))), "{len} bytes: {cut:?}");
	}
	// An enhancement layer's SPS says nothing about the base layer.
	assert_eq!(refuse_fields(&unit(&[0x42, 0x09, 0xff])), Ok(()));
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
fn dropped_pictures_leave_no_timestamps() {
	let fill = || {
		let mut timestamps = Timestamps::default();
		for time in 1..=5u32 {
			timestamps.submit(i64::from(time) * 100, time.into());
		}
		timestamps
	};
	// 100 and 200 were dropped, so an unknown time later means 400.
	let mut timestamps = fill();
	assert_eq!(timestamps.take(Some(300)), Some(3));
	timestamps.prune(300, 300);
	assert!(!timestamps.contains(100) && !timestamps.contains(200));
	assert_eq!(timestamps.take(None), Some(4));

	// A reordered picture decodes before it shows, so 200 may still come.
	let mut timestamps = fill();
	assert_eq!(timestamps.take(Some(400)), Some(4));
	timestamps.prune(400, 200);
	assert!(!timestamps.contains(100) && timestamps.contains(200));

	// Not a decode time.
	let mut timestamps = fill();
	timestamps.prune(300, 301);
	assert!(timestamps.contains(100));
}

#[test]
fn timestamps_stay_bounded_without_pictures() {
	let mut timestamps = Timestamps::default();
	for time in 0..10_000u32 {
		timestamps.submit(time.into(), u64::MAX - u64::from(time));
	}
	assert!(!timestamps.contains(9_000));
	assert_eq!(timestamps.take(Some(9_990)), Some(u64::MAX - 9_990));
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

#[test]
fn unwind_safe() {
	fn check<T: std::panic::RefUnwindSafe>() {}
	check::<Config>();
	check::<Nv12Frame<'_>>();
	check::<EncodedFrame>();
	check::<Error>();
	check::<Timestamps>();
}

// Keep the pre-port checked arithmetic as an oracle. In particular, the DWORD
// limit still applies when the host can address more than four gigabytes.
fn extent_oracle(w: u32, h: u32, stride: usize) -> Result<usize, Error> {
	if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
		return Err(Error::Invalid("NV12 requires positive even dimensions"));
	}
	let large = Error::Invalid("NV12 frame too large");
	let packed = w
		.checked_mul(h.checked_add(h / 2).ok_or(large)?)
		.filter(|&len| len as usize <= isize::MAX as usize)
		.ok_or(large)?;
	let width = w as usize;
	if stride < width {
		return Err(Error::Invalid("NV12 stride below the width"));
	}
	stride
		.checked_mul(packed as usize / width - 1)
		.and_then(|len| len.checked_add(width))
		.filter(|&len| len <= isize::MAX as usize)
		.ok_or(large)
}

#[test]
fn nv12_matches_checked_arithmetic_at_both_limits() {
	for w in [0, 1, 2, 65536, 1 << 30, u32::MAX - 1] {
		for h in [0, 2, 3, 21844, 21846, 43690, 43692, u32::MAX - 1] {
			for stride in [1, w as usize, isize::MAX as usize / 2, usize::MAX] {
				assert_eq!(
					nv12_extent(w, h, stride),
					extent_oracle(w, h, stride),
					"{w} x {h} at {stride}"
				);
			}
		}
	}
}

#[test]
fn clock_and_buffer_match_wide_arithmetic() {
	for (num, den) in [
		(1, 1),
		(1, u32::MAX),
		(30000, 1001),
		(10_000_000, 1),
		(10_000_001, 1),
		(u32::MAX, u32::MAX),
	] {
		let rate = fps(num, den);
		let (num, den) = (u128::from(num), u128::from(den));
		for index in [0, 1, 30_000, i64::MAX as u64, u64::MAX] {
			let ticks = 10_000_000 * den;
			let expected = if ticks < num {
				Err(Error::Invalid("frame duration below one tick"))
			} else {
				i64::try_from(ticks * u128::from(index) / num).map_err(|_| Error::Invalid("timestamp overflow"))
			};
			assert_eq!(rate.timestamp(index), expected);
		}
		for bitrate in [1, 2_400_000, u32::MAX] {
			let bits = u128::from(bitrate) * den;
			for floor in [1, 230_400, u32::MAX] {
				let expected = u32::try_from(3 * bits / (8 * num)).unwrap_or(u32::MAX).max(floor);
				assert_eq!(buffer_bytes(nz(bitrate), rate, nz(floor)), nz(expected));
				assert_eq!(
					holds_picture(nz(floor), nz(bitrate), rate),
					bits <= 8 * u128::from(floor) * num
				);
			}
		}
	}
}

#[test]
fn wrapped_timestamps_match_submission_order() {
	// Wrap with duplicate, non-monotone and negative times, remove a middle
	// entry and compact across the physical boundary.
	let mut stamps = Timestamps::default();
	let mut model = std::collections::VecDeque::new();
	for timestamp in 0..300u64 {
		let time = (timestamp % 97) as i64 - 48;
		stamps.submit(time, timestamp);
		if model.len() == 256 {
			model.pop_front();
		}
		model.push_back((time, timestamp));
	}
	for sample in [Some(2), Some(-48), Some(i64::MAX), None] {
		let i = sample
			.and_then(|s| model.iter().position(|&(time, _)| time == s))
			.unwrap_or(0);
		assert_eq!(stamps.take(sample), model.remove(i).map(|(_, stamp)| stamp));
	}
	stamps.prune(40, -5);
	model.retain(|&(time, _)| time >= -5);
	for (_, expected) in model {
		assert_eq!(stamps.take(None), Some(expected));
	}
	assert_eq!(stamps.take(None), None);
}

#[test]
fn slice_classification_matches_the_codec_headers() {
	use kodecs_h264::NaluType;
	for kind in 0..32 {
		let expected = match NaluType::new(kind) {
			NaluType::SliceIdr => Some(true),
			NaluType::Slice | NaluType::SliceDpa | NaluType::SliceDpb | NaluType::SliceDpc => Some(false),
			_ => None,
		};
		assert_eq!(api::avc_slice(None, kind), expected);
		assert_eq!(api::avc_slice(Some(true), kind), Some(true));
	}
	for kind in 0..64 {
		let bytes = [0, 0, 1, kind << 1, 1, 1];
		let nal = kodecs_h265::Nalu::new(&bytes[3..], bytes.len()).unwrap();
		assert_eq!(
			is_keyframe(Codec::H265, &bytes).ok(),
			nal.is_slice().then(|| nal.is_irap())
		);
	}
}
