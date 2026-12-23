//! What decoding one macroblock leaves for its neighbours and the deblocking filter, kept for the
//! whole picture: an array for each field the filter reads, and one [`Neighbour`] a macroblock for the
//! parser. The motion that later pictures also read lives in the picture's
//! [`Motion`](super::picture::Motion).

/// Per-macroblock state of the picture being decoded, indexed by macroblock address.
#[derive(Debug, Default)]
pub struct Mbs {
	/// `PicWidthInMbs`.
	pub width: usize,
	/// The index into the picture's [`SliceParams`] of each macroblock's slice.
	pub slice: Vec<u32>,
	/// `transform_size_8x8_flag`, for CABAC neighbours and the deblocking filter.
	pub transform_8x8: Vec<bool>,
	/// `QPY`, 0 for `I_PCM` (8.7.2.2).
	pub qp: Vec<i8>,
	/// The luma 4x4 blocks, by raster bit, holding coefficients, for the deblocking filter.
	pub coded: Vec<u16>,
	/// Inter prediction with a single motion across the macroblock, for deblocking.
	pub uniform: Vec<bool>,
	/// Intra mode at each 4x4 position in raster order, including when shared by an 8x8 block.
	pub modes: Vec<[u8; 16]>,
	/// What parsing the macroblocks right of and below each one reads of it.
	pub neighbours: Vec<Neighbour>,
}

/// What parsing a macroblock reads of the ones left of and above it. Unlike [`Mbs`]'s arrays it is one
/// struct, as the parser writes and reads all of it a macroblock at a time.
#[derive(Debug, Clone, Copy, Default)]
pub struct Neighbour {
	/// Whether it is `I_NxN`, whose modes its neighbours predict from.
	pub i_nxn: bool,
	/// Whether it is `P_Skip` or `B_Skip`.
	pub skip: bool,
	/// Whether it is `B_Direct_16x16`.
	pub direct: bool,
	/// `coded_block_pattern`, with `I_PCM` counted as every block coded and a skipped
	/// macroblock as none, as CABAC's contexts read them.
	pub cbp: u8,
	/// `intra_chroma_pred_mode`, 0 for inter and `I_PCM` macroblocks.
	pub chroma_mode: u8,
	/// The `coded_block_flag`s of the luma DC, Cb DC, and Cr DC blocks in bits 0 to 2, all set
	/// for `I_PCM`.
	pub dc_coded: u8,
	/// The 4x4 blocks of Cb, then Cr, by bit, holding AC coefficients, for CABAC.
	pub chroma: u8,
	/// Each list's 8x8 blocks, by bit, whose `ref_idx_lX` syntax element is above 0.
	pub ref_ctx: [u8; 2],
	/// Coefficient counts of luma blocks in raster order, then Cb, then Cr. CABAC reads each
	/// as a flag and stores 1 across the four positions of a coded 8x8 luma block.
	/// `I_PCM` counts as 16 throughout.
	pub total: [u8; 24],
	/// `Abs(mvd_lX)` of each 4x4 block, by list and component, saturated: 0 where the block
	/// predicts without that list's syntax.
	pub mvd: [[[u8; 2]; 16]; 2],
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
		fill(&mut self.transform_8x8, n, false);
		fill(&mut self.qp, n, 0);
		fill(&mut self.coded, n, 0);
		fill(&mut self.uniform, n, false);
		fill(&mut self.modes, n, [2; 16]);
		fill(&mut self.neighbours, n, Neighbour::default());
	}
}

impl Mbs {
	/// `TotalCoeff` of the blocks left of and above a macroblock whose left and top neighbours
	/// are `a` and `b`, as [`Context`](super::macroblock::Context) holds them: -1 where
	/// unavailable.
	pub fn neighbour_totals(&self, a: Option<usize>, b: Option<usize>) -> ([i8; 8], [i8; 8]) {
		let mut left = [-1i8; 8];
		let mut top = [-1i8; 8];
		if let Some(a) = a {
			let t = &self.neighbours[a].total;
			for y in 0..4 {
				left[y] = t[3 + 4 * y] as i8;
			}
			for c in 0..2 {
				for y in 0..2 {
					left[4 + 2 * c + y] = t[16 + 4 * c + 1 + 2 * y] as i8;
				}
			}
		}
		if let Some(b) = b {
			let t = &self.neighbours[b].total;
			for x in 0..4 {
				top[x] = t[12 + x] as i8;
			}
			for c in 0..2 {
				for x in 0..2 {
					top[4 + 2 * c + x] = t[16 + 4 * c + 2 + x] as i8;
				}
			}
		}
		(left, top)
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
