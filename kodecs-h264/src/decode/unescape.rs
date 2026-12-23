//! Emulation prevention removed as a NAL unit's bytes arrive (7.4.1).

use crate::syntax::Error;

/// Turns a NAL unit's payload into its RBSP a piece at a time: the RBSP
/// [`unescape`](crate::unescape) gives for the whole payload less its trailing zero bytes,
/// however the payload is split.
#[derive(Debug, Default)]
pub struct Unescaper {
	/// Zero bytes taken but not yet written, which are `trailing_zero_8bits` if the unit ends
	/// after them.
	zeros: usize,
	/// Whether the last byte was an `emulation_prevention_three_byte`, which no byte over 3 may
	/// follow.
	three: bool,
}

impl Unescaper {
	/// Appends the RBSP `bytes` continue to `out`. A sequence 7.4.1 forbids, 0x000000 to
	/// 0x000002 or 0x000003 followed by a byte over 3, fails once the RBSP before it is written.
	pub fn push(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<(), Error> {
		out.reserve(bytes.len());
		let mut rest = bytes;
		while let Some((&byte, after)) = rest.split_first() {
			if self.zeros == 0 && !self.three {
				// Most bytes need no state: copy up to the next zero at once.
				let words = rest.as_chunks::<16>().0.iter();
				let skip = 16 * words.take_while(|word| !word.contains(&0)).count();
				let run = rest[skip..].iter().position(|&b| b == 0);
				let run = run.map_or(rest.len(), |run| skip + run);
				if run > 0 {
					out.extend_from_slice(&rest[..run]);
					rest = &rest[run..];
					continue;
				}
			}
			rest = after;
			if byte == 0 {
				self.three = false;
				self.zeros += 1;
				continue;
			}
			if (self.three && byte > 3) || self.zeros > 2 || (self.zeros == 2 && byte < 3) {
				return Err(Error::Range);
			}
			self.three = self.zeros == 2 && byte == 3;
			out.resize(out.len() + self.zeros, 0);
			self.zeros = 0;
			if !self.three {
				out.push(byte);
			}
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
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
}
