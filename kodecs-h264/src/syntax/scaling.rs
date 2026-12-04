//! Scaling matrices (7.3.2.1.1.1), with the default lists (Tables 7-3 and 7-4) and the
//! fall-back rules (Table 7-2).

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::bits::{BitReader, Error};

/// `Default_4x4_Intra`, in zig-zag scan order (Table 7-3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const DEFAULT_4X4_INTRA: [u8; 16] = [6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42];
/// `Default_4x4_Inter`, in zig-zag scan order (Table 7-3).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const DEFAULT_4X4_INTER: [u8; 16] = [10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34];
/// `Default_8x8_Intra`, in 8x8 zig-zag scan order (Table 7-4).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const DEFAULT_8X8_INTRA: [u8; 64] = [
	6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27,
	27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, 31, 33, 33, 33, 33, 33, 36, 36, 36, 36,
	38, 38, 38, 40, 40, 42,
];
/// `Default_8x8_Inter`, in 8x8 zig-zag scan order (Table 7-4).
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub const DEFAULT_8X8_INTER: [u8; 64] = [
	9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 24,
	24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 28, 28, 28, 28, 28, 30, 30, 30, 30,
	32, 32, 32, 33, 33, 35,
];

/// The scaling lists: six 4x4, and two 8x8 or, in 4:4:4, six, each in scan order.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matrix {
	/// Lists 0 to 5, 16 entries each, concatenated.
	pub lists_4x4: Vec<u8>,
	/// Lists 6 and 7, or 6 to 11 in 4:4:4 (`chroma_format_idc` 3), 64 entries each,
	/// concatenated.
	pub lists_8x8: Vec<u8>,
}

#[cfg(verus_keep_ghost)]
verus! {
impl Matrix {
	/// Each list is whole.
	pub open spec fn wf(&self) -> bool {
		self.lists_4x4.len() == 96 && (self.lists_8x8.len() == 128 || self.lists_8x8.len() == 384)
	}

	/// The matrix of a sequence that is 4:4:4 exactly when `chroma_444`.
	pub open spec fn fits(&self, chroma_444: bool) -> bool {
		self.wf() && self.lists_8x8.len() == if chroma_444 { 384usize } else { 128usize }
	}
}
}

/// Appends `src[start..start + len]` to `dst`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(
	requires
		start + len <= src.len(),
	ensures
		final(dst).len() == old(dst).len() + len,
))]
fn copy(dst: &mut Vec<u8>, src: &[u8], start: usize, len: usize) {
	let mut i: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			start + len <= src.len(),
			i <= len,
			dst.len() == old(dst).len() + i,
		decreases len - i,
	))]
	while i < len {
		dst.push(src[start + i]);
		i += 1;
	}
}

/// Reads one `scaling_list()` of `size` entries into `dst`, returning
/// `useDefaultScalingMatrixFlag` (7.3.2.1.1.1).
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
	ensures
		final(r).wf(),
		res is Ok ==> final(dst).len() == old(dst).len() + size,
))]
pub(super) fn list(r: &mut BitReader, size: usize, dst: &mut Vec<u8>) -> Result<bool, Error> {
	let mut last: i32 = 8;
	let mut next: i32 = 8;
	let mut use_default = false;
	let mut j: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			j <= size,
			0 <= last <= 255,
			0 <= next <= 255,
			dst.len() == old(dst).len() + j,
		decreases size - j,
	))]
	while j < size {
		if next != 0 {
			let delta = r.read_se_bounded(-128, 127)?;
			next = (last + delta + 256) % 256;
			use_default = j == 0 && next == 0;
		}
		let value = if next == 0 { last } else { next };
		dst.push(value as u8);
		last = value;
		j += 1;
	}
	Ok(use_default)
}

/// Reads `count` present-flagged scaling lists (8 or 12 for an SPS; 6, 8, or 12 for a PPS),
/// resolving absent and default ones by fall-back rule A without `fallback` (an SPS's) or rule B
/// with it (a PPS's, falling back to its SPS's lists). The matrix holds six 8x8 lists when
/// `chroma_444`, else two.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verus_spec(res =>
	requires
		old(r).wf(),
		count == 6 || count == 8 || count == 12,
		fallback matches Some(m) ==> m.fits(chroma_444),
	ensures
		final(r).wf(),
		res matches Ok(m) ==> m.fits(chroma_444),
))]
pub(super) fn parse(
	r: &mut BitReader,
	count: usize,
	chroma_444: bool,
	fallback: Option<&Matrix>,
) -> Result<Matrix, Error> {
	let total: usize = if chroma_444 { 12 } else { 8 };
	let mut lists_4x4: Vec<u8> = Vec::new();
	let mut lists_8x8: Vec<u8> = Vec::new();
	let mut i: usize = 0;
	#[cfg_attr(verus_keep_ghost, verus_spec(
		invariant
			r.wf(),
			total == if chroma_444 { 12usize } else { 8usize },
			fallback matches Some(m) ==> m.fits(chroma_444),
			i <= total,
			lists_4x4.len() == 16 * (if i < 6 { i } else { 6 }),
			lists_8x8.len() == 64 * (if i < 6 { 0 } else { i - 6 }),
		decreases total - i,
	))]
	while i < total {
		let present = if i < count { r.flag()? } else { false };
		if i < 6 {
			let start = lists_4x4.len();
			let default: &[u8] = if i < 3 { &DEFAULT_4X4_INTRA } else { &DEFAULT_4X4_INTER };
			if present {
				if list(r, 16, &mut lists_4x4)? {
					lists_4x4.truncate(start);
					copy(&mut lists_4x4, default, 0, 16);
				}
			} else if i == 0 || i == 3 {
				match fallback {
					Some(m) => copy(&mut lists_4x4, m.lists_4x4.as_slice(), 16 * i, 16),
					None => copy(&mut lists_4x4, default, 0, 16),
				}
			} else {
				let previous = lists_4x4.clone();
				copy(&mut lists_4x4, previous.as_slice(), start - 16, 16);
			}
		} else {
			let start = lists_8x8.len();
			// Lists 6, 8, and 10 are intra, and 7, 9, and 11 inter (Table 7-2).
			let default: &[u8] = if i == 6 || i == 8 || i == 10 {
				&DEFAULT_8X8_INTRA
			} else {
				&DEFAULT_8X8_INTER
			};
			if present {
				if list(r, 64, &mut lists_8x8)? {
					lists_8x8.truncate(start);
					copy(&mut lists_8x8, default, 0, 64);
				}
			} else if i < 8 {
				match fallback {
					Some(m) => copy(&mut lists_8x8, m.lists_8x8.as_slice(), 64 * (i - 6), 64),
					None => copy(&mut lists_8x8, default, 0, 64),
				}
			} else {
				// A chroma 8x8 list falls back to the list of its kind before it, under either rule.
				let previous = lists_8x8.clone();
				copy(&mut lists_8x8, previous.as_slice(), start - 128, 64);
			}
		}
		i += 1;
	}
	Ok(Matrix { lists_4x4, lists_8x8 })
}
