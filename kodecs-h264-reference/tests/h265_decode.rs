//! kodecs-h265's software decoder over the ITU-T H.265.1 conformance streams that `just fetch` keeps, against the MD5s
//! that they come with and against FFmpeg.

use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use kodecs_h264_harness::conformance::{h265_bitstream, h265_md5s};
use kodecs_h264_reference::h265_decode::{Failure, access_units, compare, md5};
use kodecs_h265::DecodeError;

/// The streams that FFmpeg decodes to other samples than the ITU's MD5 is of. kodecs-h265 decodes them to that MD5.
const FFMPEG_FAILS: &[&str] = &["h265-SAODBLK_A_MainConcept_4", "h265-SAODBLK_B_MainConcept_4"];

/// Whether a stream is of the Main 10 profile, by its name.
fn is_main10(name: &str) -> bool {
	name.to_ascii_uppercase().contains("MAIN10")
}

/// Runs `check` with the bitstream and the hash of every stream that `select` takes, and says which fail.
fn check(select: impl Fn(&str) -> bool, count: usize, check: impl Fn(&str, &str, &[u8]) -> Result<(), String> + Sync) {
	let streams: Vec<(&str, &str)> = include_str!("../../inputs/h265-conformance.txt")
		.lines()
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.map(|line| {
			let mut fields = line.split_whitespace();
			let mut next = || fields.next().expect("input manifest lines have three fields");
			(next(), next())
		})
		.filter(|(name, _)| select(name))
		.collect();
	assert_eq!(streams.len(), count);
	let next = AtomicUsize::new(0);
	let failures = Mutex::new(Vec::new());
	std::thread::scope(|scope| {
		for _ in 0..std::thread::available_parallelism().map_or(1, usize::from).min(16) {
			scope.spawn(|| {
				while let Some(&(name, sha256)) = streams.get(next.fetch_add(1, Ordering::Relaxed)) {
					let result = h265_bitstream(sha256)
						.map_err(|err| err.to_string())
						.and_then(|stream| check(name, sha256, &stream));
					if let Err(err) = result {
						failures.lock().expect("no thread panics with it").push((name, err));
					}
				}
			});
		}
	});
	let mut failures = failures.into_inner().expect("no thread panics with it");
	failures.sort();
	let mut text = String::new();
	for (name, err) in &failures {
		writeln!(text, "{name}: {err}").expect("a string takes everything");
	}
	assert!(failures.is_empty(), "{} of {count} streams:\n{text}", failures.len());
}

/// Every Main stream decodes to exactly the samples that the ITU says.
#[test]
fn conformance() {
	check(
		|name| !is_main10(name),
		136,
		|_, sha256, stream| {
			let units = access_units(stream).map_err(|err| err.to_string())?;
			let ours = md5(&units).map_err(|err| err.to_string())?;
			let hex = ours.iter().fold(String::new(), |mut hex, byte| {
				write!(hex, "{byte:02x}").expect("a string takes everything");
				hex
			});
			let theirs = h265_md5s(sha256).map_err(|err| err.to_string())?;
			if !theirs.contains(&hex) {
				return Err(format!("decodes to {hex}, but its archive has {theirs:?}"));
			}
			Ok(())
		},
	);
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
