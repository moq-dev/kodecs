use super::{Random, bytes, rounds};
use crate::{Error, escape, split, unescape};

/// 7.3.1: each `00 00 03` loses its last byte. Up to the first sequence that 7.4.1 forbids, and whether there is none.
pub(super) fn naive_unescape(payload: &[u8]) -> (Vec<u8>, bool) {
	let forbidden = (0..payload.len()).find(|&i| matches!(payload[i..], [0, 0, 0..=2, ..] | [0, 0, 3, 4..=255, ..]));
	let mut rest = match forbidden {
		Some(at) => &payload[..at + 2],
		None => payload,
	};
	let mut out = Vec::new();
	while let [first, after @ ..] = rest {
		if let [0, 0, 3, after @ ..] = rest {
			out.extend([0, 0]);
			rest = after;
		} else {
			out.push(*first);
			rest = after;
		}
	}
	(out, forbidden.is_none())
}

#[test]
fn unescape_matches_the_syntax() {
	let mut random = Random(6);
	for round in 0..rounds(50_000) {
		let payload = bytes(&mut random, round, 40);
		assert_eq!(unescape(&payload), Ok(naive_unescape(&payload)), "{payload:x?}");
	}
}

#[test]
fn escape_round_trips() {
	let mut random = Random(7);
	for round in 0..rounds(50_000) {
		let rbsp = bytes(&mut random, round, 40);
		let mut out = vec![0, 0];
		escape(&rbsp, &mut out).unwrap();
		// It appends, and the bytes before don't count as part of the unit.
		assert_eq!(out[..2], [0, 0]);
		let payload = &out[2..];
		assert_eq!(naive_unescape(payload), (rbsp.to_vec(), true), "{rbsp:x?}");
	}
	for (rbsp, expected) in [
		(&[][..], &[][..]),
		(&[0], &[0]),
		(&[0, 0], &[0, 0, 3]),
		(&[0, 0, 0], &[0, 0, 3, 0]),
		(&[0, 0, 1], &[0, 0, 3, 1]),
		(&[0, 0, 3], &[0, 0, 3, 3]),
		(&[0, 0, 4], &[0, 0, 4]),
		(&[0, 0, 0, 0], &[0, 0, 3, 0, 0, 3]),
	] {
		let mut out = Vec::new();
		escape(rbsp, &mut out).unwrap();
		assert_eq!(out, expected);
	}
}

type Split<'a> = Result<Option<(&'a [u8], &'a [u8])>, Error>;

fn naive_split(stream: &[u8], max_bytes: usize) -> Split<'_> {
	let code = |bytes: &[u8]| bytes.windows(3).position(|it| it == [0, 0, 1]);
	let start = match code(stream) {
		Some(at) if at <= max_bytes => at,
		_ if stream.len() > max_bytes => return Err(Error::Budget),
		_ => return Ok(None),
	};
	let body = &stream[start + 3..];
	let end = code(body).unwrap_or(body.len());
	if start + end > max_bytes {
		return Err(Error::Budget);
	}
	let (unit, rest) = body.split_at(end);
	let trimmed = unit.iter().rposition(|&byte| byte != 0).map_or(0, |at| at + 1);
	Ok(Some((&unit[..trimmed], rest)))
}

#[test]
fn split_matches_the_scan() {
	let mut random = Random(8);
	for round in 0..rounds(50_000) {
		let stream = bytes(&mut random, round, 120);
		let max_bytes = [usize::MAX, random.below(130) as usize][round % 2];
		let mut rest = &stream[..];
		loop {
			let expected = naive_split(rest, max_bytes);
			assert_eq!(split(rest, max_bytes), expected, "{rest:x?} {max_bytes}");
			let Ok(Some((_, after))) = expected else { break };
			rest = after;
		}
	}
}

#[test]
fn split_trims_and_counts() {
	let stream = [0, 0, 0, 1, 0x65, 0x80, 0, 0, 0, 1, 0, 0, 1, 0x41];
	let (unit, rest) = split(&stream, usize::MAX).unwrap().unwrap();
	assert_eq!(unit, [0x65, 0x80]);
	let (empty, rest) = split(rest, usize::MAX).unwrap().unwrap();
	assert_eq!(empty, []);
	let (unit, rest) = split(rest, usize::MAX).unwrap().unwrap();
	assert_eq!((unit, rest), (&[0x41][..], &[][..]));
	assert_eq!(split(rest, usize::MAX), Ok(None));
	// The zero before the start code, the unit and the zero after it, but not the code.
	assert!(split(&stream, 4).unwrap().is_some());
	assert_eq!(split(&stream, 3), Err(Error::Budget));
}
