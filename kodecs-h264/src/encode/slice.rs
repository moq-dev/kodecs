//! A slice's macroblocks written a row at a time, apart from what a row doesn't know before the rows
//! above are written. In CAVLC that is how many macroblocks they left skipped, and where in a byte
//! it starts, and in CABAC the states of its contexts.

#![forbid(unsafe_code)]

use super::cabac::{self, Neighbour, Overflow, RowBins, States, Writer, zero_words};
use super::cavlc;
use crate::api;
#[cfg(test)]
use crate::decode::macroblock::Kind;
use crate::decode::macroblock::{Context, Mb};
use crate::syntax::Error;
use crate::syntax::write::BitWriter;

/// A row of macroblocks in a slice's entropy coding.
#[derive(Debug)]
pub enum Row {
	Cavlc(RowBits),
	Cabac(Box<RowBins>),
}

impl Row {
	/// A row of CABAC or CAVLC macroblocks.
	pub fn new(cabac: bool) -> Self {
		if cabac {
			Self::Cabac(Box::default())
		} else {
			Self::Cavlc(RowBits::default())
		}
	}

	/// Empties the row. Of a CABAC slice, `states` are about the ones it starts from.
	pub fn clear(&mut self, states: Option<&States>) {
		match self {
			Self::Cavlc(row) => row.clear(),
			Self::Cabac(row) => row.clear(states.expect("a CABAC slice's states").clone()),
		}
	}

	/// Adds the row's next macroblock, between the CABAC syntax of its neighbours `near`. Fails with
	/// `Range`, adding nothing, on one `I_PCM` should code instead. A CAVLC slice has one QP, so only CABAC
	/// takes the macroblock's `qp`.
	pub fn push(&mut self, ctx: &Context, near: [Option<&Neighbour>; 2], qp: u8, mb: &Mb) -> Result<(), Error> {
		match self {
			Self::Cavlc(row) => row.write(ctx, mb),
			Self::Cabac(row) => {
				let slice = cabac::Slice {
					refs: ctx.refs[0],
					qp,
					high: ctx.transform_8x8,
				};
				row.push_with(ctx.p, near, slice, mb)
			}
		}
	}
}

/// A slice, written from the top.
pub enum Slice {
	Cavlc {
		w: BitWriter,
		/// The macroblocks skipped since the last coded one.
		skipped: u32,
	},
	Cabac(Box<Writer>),
}

impl Slice {
	/// The start of a slice after `header`, of a P slice if `ctx.p`, at `qp`.
	pub fn new(cabac: bool, header: BitWriter, ctx: &Context, qp: i32) -> Result<Self, Error> {
		Ok(if cabac {
			Self::Cabac(Box::new(Writer::new(header, ctx.p, qp)?))
		} else {
			Self::Cavlc { w: header, skipped: 0 }
		})
	}

	/// The states of a CABAC slice's contexts after the rows so far.
	pub fn states(&self) -> Option<States> {
		match self {
			Self::Cavlc { .. } => None,
			Self::Cabac(w) => Some(w.states()),
		}
	}

	/// The bits written so far.
	pub fn bits(&self) -> usize {
		match self {
			Self::Cavlc { w, .. } => w.len(),
			Self::Cabac(w) => w.bits(),
		}
	}

	/// Appends the next `row`, or in CABAC finds a macroblock in it too large.
	pub fn append(&mut self, ctx: &Context, row: &Row) -> Result<Result<(), Overflow>, Error> {
		match (self, row) {
			(Self::Cavlc { w, skipped }, Row::Cavlc(row)) => row.append(ctx, skipped, w).map(Ok),
			(Self::Cabac(w), Row::Cabac(row)) => w.append(row),
			_ => unreachable!("a slice's rows share its entropy coding"),
		}
	}

	/// Ends the slice of a picture of `macroblocks`, returning its RBSP.
	pub fn finish(self, macroblocks: usize) -> Result<Vec<u8>, Error> {
		match self {
			Self::Cavlc { w, skipped } => api::finish_cavlc(w, skipped),
			Self::Cabac(w) => {
				let (mut rbsp, bins) = w.finish()?;
				// Its NAL unit is at least a header byte longer, or more with emulation prevention, so this may
				// add a word or two more than it must.
				let words = zero_words(bins, macroblocks as u64, rbsp.len() as u64 + 1);
				rbsp.resize(rbsp.len() + 2 * words as usize, 0);
				Ok(rbsp)
			}
		}
	}
}

pub struct RowBits {
	inner: api::RowBits,
}

impl Default for RowBits {
	fn default() -> Self {
		Self {
			inner: api::RowBits::new(),
		}
	}
}

impl std::fmt::Debug for RowBits {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("RowBits").finish_non_exhaustive()
	}
}

impl RowBits {
	pub fn clear(&mut self) {
		self.inner.clear();
	}

	fn write(&mut self, ctx: &Context, mb: &Mb) -> Result<(), Error> {
		cavlc::push_row(&mut self.inner, ctx, mb)
	}

	pub fn append(&self, ctx: &Context, skipped: &mut u32, w: &mut BitWriter) -> Result<(), Error> {
		*skipped = self.inner.append(ctx.p, ctx.b, *skipped, w)?;
		Ok(())
	}
}

#[cfg(test)]
mod test;
