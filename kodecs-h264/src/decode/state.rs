//! What decoding one macroblock leaves for its neighbours and the deblocking filter, kept for
//! the whole picture as structure-of-arrays. The motion that later pictures also read lives in
//! the picture's [`Motion`](super::picture::Motion).

/// Per-macroblock state of the picture being decoded, indexed by macroblock address.
#[derive(Debug, Default)]
pub struct Mbs {
	/// `PicWidthInMbs`.
	pub width: usize,
	/// The index into the picture's [`SliceParams`] of each macroblock's slice.
	pub slice: Vec<u32>,
	/// Whether each macroblock is `I_NxN`, whose 4x4 modes its neighbours predict from.
	pub i4x4: Vec<bool>,
	/// Whether each macroblock is `P_Skip` or `B_Skip`.
	pub skip: Vec<bool>,
	/// Whether each macroblock is `B_Direct_16x16`.
	pub direct: Vec<bool>,
	/// `QPY`, 0 for `I_PCM` (8.7.2.2).
	pub qp: Vec<i8>,
	/// The non-zero coefficients of each 4x4 block: luma in raster order, then Cb, then Cr; 16
	/// throughout `I_PCM`, as its neighbours' contexts count it.
	pub total: Vec<[u8; 24]>,
	/// The luma 4x4 blocks, by raster bit, holding coefficients, for the deblocking filter.
	pub coded: Vec<u16>,
	/// `Intra4x4PredMode` of each 4x4 block, in raster order.
	pub modes: Vec<[u8; 16]>,
	/// `coded_block_pattern`, with `I_PCM` counted as every block coded and a skipped
	/// macroblock as none, as CABAC's contexts read them.
	pub cbp: Vec<u8>,
	/// `intra_chroma_pred_mode`, 0 for inter and `I_PCM` macroblocks.
	pub chroma_mode: Vec<u8>,
	/// The `coded_block_flag`s of the luma DC, Cb DC, and Cr DC blocks in bits 0 to 2, all set
	/// for `I_PCM`.
	pub dc_coded: Vec<u8>,
	/// `Abs(mvd_lX)` of each 4x4 block, by list and component, saturated: 0 where the block
	/// predicts without that list's syntax.
	pub mvd: Vec<[[[u8; 2]; 16]; 2]>,
	/// Each list's 8x8 blocks, by bit, whose `ref_idx_lX` syntax element is above 0.
	pub ref_ctx: Vec<[u8; 2]>,
}

impl Mbs {
	/// Sizes every array for a picture of `width` by `height` macroblocks.
	pub fn reset(&mut self, width: usize, height: usize) {
		fn fill<T: Clone>(v: &mut Vec<T>, n: usize, value: T) {
			v.clear();
			v.resize(n, value);
		}
		let n = width * height;
		self.width = width;
		fill(&mut self.slice, n, 0);
		fill(&mut self.i4x4, n, false);
		fill(&mut self.skip, n, false);
		fill(&mut self.direct, n, false);
		fill(&mut self.qp, n, 0);
		fill(&mut self.total, n, [0; 24]);
		fill(&mut self.coded, n, 0);
		fill(&mut self.modes, n, [2; 16]);
		fill(&mut self.cbp, n, 0);
		fill(&mut self.chroma_mode, n, 0);
		fill(&mut self.dc_coded, n, 0);
		fill(&mut self.mvd, n, [[[0; 2]; 16]; 2]);
		fill(&mut self.ref_ctx, n, [0; 2]);
	}
}

/// What the deblocking filter takes from each slice's header and PPS.
#[derive(Debug, Clone, Copy)]
pub struct SliceParams {
	/// `disable_deblocking_filter_idc`.
	pub disable: u8,
	/// `FilterOffsetA`.
	pub alpha_offset: i32,
	/// `FilterOffsetB`.
	pub beta_offset: i32,
	/// `chroma_qp_index_offset` and `second_chroma_qp_index_offset`.
	pub chroma_qp_offset: [i32; 2],
}
