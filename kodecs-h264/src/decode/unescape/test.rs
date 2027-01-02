use super::*;
use crate::unescape;

/// Split anywhere, the unescaper gives what `unescape` gives whole, less trailing zeros, and
/// fails where it fails.
#[test]
fn matches_unescape() {
	let mut seed = 0x2545_f491_4f6c_dd1du64;
	let mut next = |n: u64| {
		seed ^= seed << 13;
		seed ^= seed >> 7;
		seed ^= seed << 17;
		seed % n
	};
	let (mut ok, mut err) = (0, 0);
	for _ in 0..50_000 {
		// Mostly zeros and small bytes, so emulation prevention and its errors are common.
		let len = next(24) as usize;
		let payload: Vec<u8> = (0..len)
			.map(|_| match next(8) {
				0..=3 => 0,
				4 => 3,
				5 => next(3) as u8,
				_ => next(256) as u8,
			})
			.collect();
		let end = payload.iter().rposition(|&b| b != 0).map_or(0, |last| last + 1);
		let want = unescape(&payload[..end], usize::MAX);

		let mut unescaper = Unescaper::default();
		let mut got = Vec::new();
		let mut status = Ok(());
		let mut at = 0;
		while at < payload.len() && status.is_ok() {
			let step = 1 + next(4) as usize;
			let piece = &payload[at..payload.len().min(at + step)];
			status = unescaper.push(piece, &mut got);
			at += piece.len();
		}
		match want {
			Ok(want) => {
				assert_eq!(status, Ok(()), "{payload:02x?}");
				assert_eq!(got, want, "{payload:02x?}");
				ok += 1;
			}
			Err(want) => {
				assert_eq!(status, Err(want), "{payload:02x?}");
				err += 1;
			}
		}
	}
	assert!(ok > 1000 && err > 1000, "{ok} unescaped, {err} refused");
}

/// Long nonzero runs either side of an escape, including a packet boundary
/// between each pair of its bytes. A bad byte after 00 00 03 ends the prefix.
#[test]
fn runs_around_escape() {
	let run = [7; 65];
	for after in 0..=4 {
		let payload = [run.as_slice(), &[0, 0, 3, after], &run].concat();
		for split in 0..=payload.len() {
			let mut reader = Unescaper::default();
			let mut out = Vec::new();
			let result = reader
				.push(&payload[..split], &mut out)
				.and_then(|()| reader.push(&payload[split..], &mut out));
			if after == 4 {
				assert_eq!(result, Err(crate::Error::Range));
				assert_eq!(out, [run.as_slice(), &[0, 0]].concat());
			} else {
				assert_eq!(result, Ok(()));
				assert_eq!(out, [run.as_slice(), &[0, 0, after], &run].concat());
			}
		}
	}
}
