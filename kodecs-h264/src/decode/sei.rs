//! The recovery point SEI message (D.1.8, D.2.8), the only one the decoder reads.

use crate::syntax::BitReader;

/// Whether an SEI RBSP says the picture after it is a recovery point: its `recovery_frame_cnt`
/// is 0, so what follows that picture in output order needs nothing from before it.
///
/// SEI messages are optional to decode, so a malformed one says nothing rather than failing.
pub fn recovers(rbsp: &[u8]) -> bool {
	let mut rest = rbsp;
	// Each message is its type and size, each a run of 0xff bytes and a last one, then its
	// payload (7.3.2.3.1); the trailing bits' 0x80 alone ends them.
	while rest.len() > 1 {
		let (Some(kind), Some(size)) = (number(&mut rest), number(&mut rest)) else {
			return false;
		};
		let Some((payload, next)) = rest.split_at_checked(size) else {
			return false;
		};
		if kind == 6 && BitReader::new(payload).and_then(|mut bits| bits.read_ue()) == Ok(0) {
			return true;
		}
		rest = next;
	}
	false
}

/// Reads a payload type or size: 255 for each 0xff byte, plus the byte after them.
fn number(rest: &mut &[u8]) -> Option<usize> {
	let run = rest.iter().take_while(|&&b| b == 0xff).count();
	let last = *rest.get(run)?;
	*rest = &rest[run + 1..];
	run.checked_mul(255)?.checked_add(usize::from(last))
}

#[cfg(test)]
mod test;
