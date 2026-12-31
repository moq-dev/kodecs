//! kodecs-h265's software decoder over the ITU-T H.265.1 conformance streams that `just fetch` keeps, against the MD5s
//! that they come with and against FFmpeg.

mod h265_streams;

use h265_streams::{check, is_main10};
use kodecs_h264_reference::h265_decode::{Failure, access_units, compare};
use kodecs_h265::DecodeError;

/// The streams that FFmpeg decodes to other samples than the ITU's MD5 is of. kodecs-h265 decodes them to that MD5.
const FFMPEG_FAILS: &[&str] = &["h265-SAODBLK_A_MainConcept_4", "h265-SAODBLK_B_MainConcept_4"];

/// Every Main stream decodes to exactly the samples that the ITU says.
#[test]
fn conformance() {
	h265_streams::conformance();
}

/// FFmpeg outputs the same pictures, in the same order and for the same access units, which the MD5s don't tell.
#[test]
fn ffmpeg() {
	check(
		|name| !is_main10(name),
		136,
		|name, _, stream| match (compare(stream), FFMPEG_FAILS.contains(&name)) {
			(Ok(0), _) => Err("no picture came out".into()),
			(Ok(_), false) | (Err(Failure::Samples(_)), true) => Ok(()),
			(Ok(_), true) => Err("FFmpeg decodes it now: take it off FFMPEG_FAILS".into()),
			(Err(err), _) => Err(err.to_string()),
		},
	);
}

/// FFmpeg agrees on kodecs-h265's own fixtures, whose digests its `examples/parity.rs` pins.
#[test]
fn fixtures() {
	for (name, stream, pictures) in [
		(
			"bframes",
			&include_bytes!("../../kodecs-h265/tests/data/main_64x64_bframes_10f.h265")[..],
			10,
		),
		(
			"weightp",
			include_bytes!("../../kodecs-h265/tests/data/main_64x64_weightp_8f.h265"),
			8,
		),
		(
			"wpp_slices",
			include_bytes!("../../kodecs-h265/tests/data/main_200x130_wpp_slices_5f.h265"),
			5,
		),
	] {
		assert_eq!(compare(stream), Ok(pictures), "{name}");
	}
}

/// No Main 10 stream decodes, not even in part.
#[test]
fn main10() {
	check(is_main10, 11, |_, _, stream| {
		let mut decoder = kodecs_h265::Decoder::new();
		for (id, unit) in access_units(stream).map_err(|err| err.to_string())?.iter().enumerate() {
			let result = decoder.decode_access_unit(unit, id as u64);
			if result != Err(DecodeError::Unsupported("general_profile_idc")) {
				return Err(format!("access unit {id} is {result:?}"));
			}
		}
		decoder.flush();
		match decoder.next_picture() {
			Some(_) => Err("a picture came out".into()),
			None => Ok(()),
		}
	});
}
