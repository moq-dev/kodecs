//! Adapts the encoder's row workers and slice header to the Rattle CABAC emitter.
//! The workers list bins independently. Only the writer needs all preceding rows.
#![forbid(unsafe_code)]

use std::fmt;

pub use crate::api::zero_words;
use crate::api::{self, CabacError, CabacKind};
use crate::decode::macroblock::{Kind, Mb};
use crate::decode::tables::CABAC_INIT;
use crate::syntax::Error;
use crate::syntax::write::BitWriter;

/// The I and P (cabac_init_idc 0) columns of the decoder's initialization table.
/// Rattle accepts slices of arrays, so unpack the Rust tuples at compile time.
const INIT: [[[i8; 2]; 276]; 2] = {
	let mut init = [[[0; 2]; 276]; 2];
	let mut i = 0;
	while i < 276 {
		let [(m, n), (p, q), ..] = CABAC_INIT[i];
		init[0][i] = [m, n];
		init[1][i] = [p, q];
		i += 1;
	}
	init
};

#[derive(Clone)]
pub struct States(api::States);

impl States {
	pub fn new(p: bool, qp: i32) -> Self {
		Self(api::States::new(&INIT[usize::from(p)], qp).expect("276 initialization pairs"))
	}

	/// The untrusted RDO estimate. The least probable symbol's probability falls
	/// from a half in state 0 to 0.01875 in state 62 (9.3.1.2).
	pub fn entropy(&self, i: usize, bin: bool) -> f64 {
		let state = self.0.contexts()[i];
		let least = 0.5 * (0.01875f64 / 0.5).powf(f64::from(state >> 1) / 63.0);
		-if bin == (state & 1 != 0) { 1.0 - least } else { least }.log2()
	}
}

pub(super) fn view(mb: &Mb) -> api::CabacMb<'_> {
	view_with_refs(mb, 1)
}

pub(super) fn view_with_refs(mb: &Mb, refs: u8) -> api::CabacMb<'_> {
	let kind = match mb.kind {
		Kind::Skip => CabacKind::Skip,
		Kind::Pcm => CabacKind::Pcm,
		Kind::INxN => CabacKind::NxN,
		Kind::I16x16(mode) => CabacKind::Intra16(mode),
		Kind::Inter16x16 => CabacKind::Inter16,
		Kind::Inter16x8 => CabacKind::Wide,
		Kind::Inter8x16 => CabacKind::Tall,
		Kind::Inter8x8 { ref0: false } => CabacKind::Inter8,
		_ => CabacKind::Unsupported,
	};
	api::macroblock(
		kind,
		&mb.sub,
		&mb.rem_modes,
		mb.chroma_mode,
		&mb.mvd[0],
		refs,
		&mb.ref_idx,
		mb.cbp,
		mb.qp_delta,
		&mb.dc,
		&mb.luma,
		&mb.chroma_dc,
		&mb.chroma_ac,
		&mb.total,
		&mb.pcm,
	)
	.expect("fixed macroblock array lengths")
}

#[derive(Clone, Copy)]
pub struct Neighbour(api::Neighbour);

impl fmt::Debug for Neighbour {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Neighbour")
			.field("skipped", &self.skipped())
			.finish_non_exhaustive()
	}
}

impl Neighbour {
	pub fn new(mb: &Mb) -> Self {
		Self(api::Neighbour::new(view(mb)))
	}

	pub fn skipped(&self) -> bool {
		self.0.skipped()
	}

	fn beside(n: Option<&Self>) -> api::Neighbour {
		n.map_or_else(|| api::Neighbour::empty(false), |n| n.0)
	}

	pub fn first_mvd(near: [Option<&Self>; 2]) -> [usize; 2] {
		let [a, b] = near.map(Self::beside);
		api::Neighbour::first_mvd(a, b)
	}
}

pub struct RowBins(api::RowBins);

impl fmt::Debug for RowBins {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("RowBins")
			.field("operations", &self.0.ops().len())
			.finish_non_exhaustive()
	}
}

impl Default for RowBins {
	fn default() -> Self {
		Self(api::RowBins::new())
	}
}

/// Not a `From`, since a second one for the public [`Error`] could leave a caller's `?` ambiguous.
fn failure(error: CabacError) -> Error {
	match error {
		CabacError::Range => Error::Range,
		CabacError::Unsupported => Error::Unsupported,
		CabacError::OutOfMemory => Error::OutOfMemory,
	}
}

impl RowBins {
	pub fn clear(&mut self, states: States) {
		self.0.clear(states.0);
	}

	#[cfg(test)]
	pub fn push(&mut self, p: bool, near: [Option<&Neighbour>; 2], mb: &Mb) -> Result<(), Error> {
		self.push_with_refs(p, near, 1, mb)
	}

	pub fn push_with_refs(&mut self, p: bool, near: [Option<&Neighbour>; 2], refs: u8, mb: &Mb) -> Result<(), Error> {
		let [a, b] = near.map(Neighbour::beside);
		self.0.push(p, a, b, view_with_refs(mb, refs)).map_err(failure)
	}
}

pub struct Writer(api::Writer);

#[derive(Debug)]
pub struct Overflow;

impl Writer {
	pub fn new(mut header: BitWriter, p: bool, qp: i32) -> Result<Self, Error> {
		// cabac_alignment_one_bit
		while !header.byte_aligned() {
			header.bit(true);
		}
		Ok(Self(api::Writer::new(header.into_bytes()?, States::new(p, qp).0)))
	}

	pub fn states(&self) -> States {
		States(self.0.states())
	}

	pub fn bits(&self) -> usize {
		self.0.bits() as usize
	}

	/// Appends `row`, or finds a macroblock in it too large.
	pub fn append(&mut self, row: &RowBins) -> Result<Result<(), Overflow>, Error> {
		match self.0.append(&row.0) {
			Ok(()) => Ok(Ok(())),
			Err(CabacError::Range) => Ok(Err(Overflow)),
			Err(error) => Err(failure(error)),
		}
	}

	pub fn finish(self) -> Result<(Vec<u8>, u64), Error> {
		self.0.finish().map_err(failure)
	}
}

#[cfg(test)]
mod test;
