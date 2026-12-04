//! What decoding one macroblock leaves for its neighbours and the deblocking filter, kept for
//! the whole picture as structure-of-arrays.

/// Per-macroblock state of the picture being decoded, indexed by macroblock address.
#[derive(Debug, Default)]
pub struct Mbs {
	/// `PicWidthInMbs`.
	pub width: usize,
	/// The index into the picture's [`SliceParams`] of each macroblock's slice.
	pub slice: Vec<u32>,
	/// Whether each macroblock is intra predicted.
	pub intra: Vec<bool>,
	/// Whether each macroblock is `I_NxN`, whose 4x4 modes its neighbours predict from.
	pub i4x4: Vec<bool>,
	/// Whether each macroblock is `P_Skip`.
	pub skip: Vec<bool>,
	/// `QPY`, 0 for `I_PCM` (8.7.2.2).
	pub qp: Vec<i8>,
	/// `TotalCoeff` of each 4x4 block: luma in raster order, then Cb, then Cr; 16 throughout
	/// `I_PCM`, as its neighbours' `nC` counts it.
	pub total: Vec<[u8; 24]>,
	/// The luma 4x4 blocks, by raster bit, holding coefficients, for the deblocking filter.
	pub coded: Vec<u16>,
	/// `Intra4x4PredMode` of each 4x4 block, in raster order.
	pub modes: Vec<[u8; 16]>,
	/// The list 0 motion vector of each 4x4 block, in raster order.
	pub mv: Vec<[[i16; 2]; 16]>,
	/// `refIdxL0` of each 8x8 block, -1 in intra macroblocks.
	pub ref_idx: Vec<[i8; 4]>,
	/// The reference picture of each 8x8 block, for the deblocking filter, which compares
	/// pictures rather than indices.
	pub refs: Vec<[u64; 4]>,
}

impl Mbs {
	/// Sizes every array for a picture of `width` by `height` macroblocks.
	pub fn reset(&mut self, width: usize, height: usize) {
		let n = width * height;
		self.width = width;
		self.slice.clear();
		self.slice.resize(n, 0);
		self.intra.clear();
		self.intra.resize(n, false);
		self.i4x4.clear();
		self.i4x4.resize(n, false);
		self.skip.clear();
		self.skip.resize(n, false);
		self.qp.clear();
		self.qp.resize(n, 0);
		self.total.clear();
		self.total.resize(n, [0; 24]);
		self.coded.clear();
		self.coded.resize(n, 0);
		self.modes.clear();
		self.modes.resize(n, [2; 16]);
		self.mv.clear();
		self.mv.resize(n, [[0; 2]; 16]);
		self.ref_idx.clear();
		self.ref_idx.resize(n, [-1; 4]);
		self.refs.clear();
		self.refs.resize(n, [0; 4]);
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
