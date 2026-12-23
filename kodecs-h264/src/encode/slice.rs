//! A slice's macroblocks written a row at a time, apart from the two things a row doesn't know
//! before the rows above are written: how many macroblocks they left skipped, and where in a byte
//! it starts.

use super::cavlc;
use crate::decode::macroblock::{Context, Kind, Mb};
use crate::syntax::Error;
use crate::syntax::write::BitWriter;

/// A row of macroblocks in CAVLC.
#[derive(Debug, Default)]
pub struct RowBits {
	/// The macroblocks skipped before the first coded one, once there is one.
	lead: Option<u32>,
	/// The macroblocks skipped since the last coded one.
	skipped: u32,
	/// Each `I_PCM` macroblock, whose samples align to the slice's bytes, after the bits before it.
	pcm: Vec<(BitWriter, Mb)>,
	/// The bits after the last of them.
	bits: BitWriter,
}

impl RowBits {
	/// Empties the row.
	pub fn clear(&mut self) {
		self.lead = None;
		self.skipped = 0;
		self.pcm.clear();
		self.bits.clear();
	}

	/// Adds the row's next macroblock, whose `macroblock_layer()` is `bits` unless it is skipped or
	/// `I_PCM`.
	pub fn push(&mut self, ctx: &Context, mb: &Mb, bits: &BitWriter) -> Result<(), Error> {
		if mb.kind == Kind::Skip {
			self.skipped += 1;
			return Ok(());
		}
		let skipped = std::mem::take(&mut self.skipped);
		if self.lead.is_none() {
			self.lead = Some(skipped);
		} else if ctx.p {
			self.bits.ue(skipped)?;
		}
		if mb.kind == Kind::Pcm {
			self.pcm.push((std::mem::take(&mut self.bits), mb.clone()));
		} else {
			self.bits.append(bits);
		}
		Ok(())
	}

	/// Appends the row to the slice in `w`, whose last `skipped` macroblocks are skipped.
	pub fn append(&self, ctx: &Context, skipped: &mut u32, w: &mut BitWriter) -> Result<(), Error> {
		let Some(lead) = self.lead else {
			*skipped += self.skipped;
			return Ok(());
		};
		if ctx.p {
			w.ue(*skipped + lead)?;
		}
		*skipped = self.skipped;
		for (bits, mb) in &self.pcm {
			w.append(bits);
			cavlc::write(w, ctx, mb)?;
		}
		w.append(&self.bits);
		Ok(())
	}
}

#[cfg(test)]
mod test;
