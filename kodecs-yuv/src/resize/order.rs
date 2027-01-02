use crate::Size;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Order {
	/// Vertical first, sixteen output rows at a time with Q14 weights.
	Bands,
	/// One column or row at a time with Q26 weights.
	Horizontal,
	Vertical,
}

impl Order {
	pub(crate) fn choose(src: Size, dst: Size, x_taps: usize, y_taps: usize, allow_bands: bool) -> Self {
		// Per channel, the first pass filters the intermediate rectangle, the second the output.
		// A rectangle can hold 2^32 samples and each dot product up to 2^16 taps.
		let (w, h) = (src.width as u64, src.height as u64);
		let (out_w, out_h) = (dst.width as u64, dst.height as u64);
		let (x, y) = (x_taps as u64, y_taps as u64);
		let horizontal = out_w * h * x + out_w * out_h * y;
		let vertical = w * out_h * y + out_w * out_h * x;

		// sum_rows uses four vector multiplies per 32 bytes, sum_columns two per
		// sixteen rows. Count one channel so interleaving can't change chroma rounding.
		let bands = 4 * w.div_ceil(32) * out_h * y + 2 * out_w * out_h.div_ceil(16) * x;
		if allow_bands && bands <= horizontal.min(vertical) {
			Self::Bands
		} else if horizontal < vertical {
			Self::Horizontal
		} else {
			Self::Vertical
		}
	}
}
