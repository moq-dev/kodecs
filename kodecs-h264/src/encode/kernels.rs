//! The encoder's cost and quantization kernels, each over a [`Strip`]: four 4x4 blocks side by
//! side, as many samples as a vector register holds.
//!
//! The proven Rattle runtime does the arithmetic. What is here gathers the samples, and refuses none, as
//! a [`Block`] always holds what its size says. The tests hold each kernel to scalar twins written from
//! the equations.

use crate::decode::tables::ZIGZAG;

/// Four rows of 16 samples: four 4x4 blocks side by side.
pub type Strip = [[u8; 16]; 4];

/// The sums of the samples of a 16x16 block's 16 rows, or of its columns.
pub type Sums = [u16; 16];

/// A block's samples in a plane, `stride` apart by row, from its top-left one.
#[derive(Debug, Clone, Copy)]
pub struct Block<'a> {
	pub data: &'a [u8],
	pub stride: usize,
}

impl<'a> Block<'a> {
	/// Row `y`'s first `W` samples.
	#[inline(always)]
	pub fn row<const W: usize>(&self, y: usize) -> &'a [u8; W] {
		self.data[y * self.stride..][..W].try_into().expect("W samples")
	}

	/// The strip of a 16-wide block from row `y`.
	#[inline(always)]
	pub fn strip(&self, y: usize) -> Strip {
		std::array::from_fn(|j| *self.row(y + j))
	}

	/// An 8x8 block's four 4x4 blocks, in raster order.
	pub fn quarters(&self) -> Strip {
		std::array::from_fn(|j| {
			let mut row = [0; 16];
			row[..8].copy_from_slice(self.row::<8>(j));
			row[8..].copy_from_slice(self.row::<8>(4 + j));
			row
		})
	}

	/// The four 4x4 blocks on a 16x16 block's diagonal.
	pub fn diagonal(&self) -> Strip {
		let mut strip = [[0; 16]; 4];
		for (j, row) in strip.iter_mut().enumerate() {
			for (b, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
				out.copy_from_slice(&self.row::<16>(4 * b + j)[4 * b..4 * b + 4]);
			}
		}
		strip
	}

	/// The sums of a 16x16 block's rows, then of its columns.
	pub fn sums(&self) -> (Sums, Sums) {
		let mut columns = [0; 16];
		let rows = std::array::from_fn(|y| {
			let row = self.row::<16>(y);
			for (sum, &sample) in columns.iter_mut().zip(row) {
				*sum += u16::from(sample);
			}
			row.iter().map(|&sample| u16::from(sample)).sum()
		});
		(rows, columns)
	}

	/// How many of a 16x16 block's samples equal the one to their left, of 240.
	pub fn repeats(&self) -> u32 {
		let mut columns = [0u8; 16];
		for y in 0..16 {
			let row = self.row::<16>(y);
			let mut left = [row[0]; 16];
			left[1..].copy_from_slice(&row[..15]);
			for ((sum, a), b) in columns.iter_mut().zip(row).zip(&left) {
				*sum += u8::from(a == b);
			}
		}
		// The first of each row was compared with itself.
		columns.into_iter().map(u32::from).sum::<u32>() - 16
	}

	/// Whether at least half of a 16x16 block's samples repeat, as a drawn one's do and a camera's noise never lets them.
	pub fn drawn(&self) -> bool {
		self.repeats() >= 120
	}

	/// The sum of a 16x16 block's absolute differences from its mean.
	pub fn deviation(&self) -> u32 {
		let mean = (self.sums().0.iter().map(|&s| u32::from(s)).sum::<u32>() / 256) as u8;
		(0..16)
			.map(|y| {
				self.row::<16>(y)
					.iter()
					.map(|&s| u32::from(s.abs_diff(mean)))
					.sum::<u32>()
			})
			.sum()
	}

	/// A 4x4 block, four times.
	pub fn repeated(&self) -> Strip {
		std::array::from_fn(|j| {
			let mut row = [[0; 4]; 4];
			row.fill(*self.row(j));
			*row.as_flattened().first_chunk().expect("16 samples")
		})
	}
}

/// The [`Quant`] rounding of intra blocks.
pub const INTRA: u32 = 3;

/// How a QP quantizes a strip's coefficients.
#[derive(Debug, Clone)]
pub struct Quant {
	/// The quantizer parameter, in the range accepted by the Rattle kernel.
	pub qp: u8,
	/// Whether the DC coefficient is coded with the block's levels.
	dc: bool,
	/// The denominator of the rounding fraction.
	pub rounding: u32,
}

impl Quant {
	/// Quantization at `qp`, of every coefficient or, where the DC is coded apart, of the AC ones,
	/// leaving the DC level 0. A level rounds up over its last `1 / rounding`: a third, [`INTRA`], suits
	/// intra residuals, and less suits ones likelier to be 0.
	pub fn new(qp: i32, dc: bool, rounding: u32) -> Self {
		Self {
			qp: qp as u8,
			dc,
			rounding,
		}
	}
}

/// A strip's quantized levels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Levels {
	/// The levels, each block's in raster order at its place in the strip.
	pub rows: [[i16; 16]; 4],
	/// Each block's DC coefficient, not quantized.
	pub dc: [i16; 4],
	/// Which blocks have a level other than 0, a bit each.
	pub coded: u8,
}

impl Levels {
	/// Writes block `b`'s levels from scan position `first` on into `out`, returning how many
	/// aren't 0.
	pub fn scan(&self, b: usize, first: usize, out: &mut [i32; 16]) -> u8 {
		*out = [0; 16];
		if self.coded >> b & 1 == 0 {
			return 0;
		}
		let mut count = 0;
		for (out, &at) in out.iter_mut().zip(&ZIGZAG[first..]) {
			let at = usize::from(at);
			*out = self.rows[at / 4][4 * b + at % 4].into();
			count += u8::from(*out != 0);
		}
		count
	}
}

/// Each block's SATD: the sum of its absolute Hadamard-transformed differences, halved, a closer
/// estimate of the bits a residual costs than their plain sum.
pub fn satd(a: &Strip, b: &Strip) -> [u32; 4] {
	crate::api::satd16x4(a.as_flattened(), 16, b.as_flattened(), 16).expect("strips hold their blocks")
}

/// The SATD of an 8x8 block.
pub fn satd8(a: Block<'_>, b: Block<'_>) -> u32 {
	satd(&a.quarters(), &b.quarters()).iter().sum()
}

/// The SATD of a 16x16 block, or its upper half's where that is `limit` or more.
pub fn satd16(a: Block<'_>, b: Block<'_>, limit: u32) -> u32 {
	if limit == u32::MAX {
		return crate::api::satd16x16(a.data, a.stride, b.data, b.stride).expect("the blocks are whole");
	}
	let half = |from: usize| -> u32 {
		[from, from + 4]
			.into_iter()
			.flat_map(|y| {
				let [a_data, b_data] = [a, b].map(|block| &block.data[y * block.stride..]);
				crate::api::satd16x4(a_data, a.stride, b_data, b.stride).expect("the blocks are whole")
			})
			.sum()
	};
	let upper = half(0);
	if upper >= limit { upper } else { upper + half(8) }
}

/// The sum of absolute differences of each 8x8 quadrant of a 16x16 block, a cruder and cheaper
/// cost than [`satd16`].
pub fn sads(a: Block<'_>, b: Block<'_>) -> [u32; 4] {
	crate::api::sads16x16(a.data, a.stride, b.data, b.stride).expect("the blocks are whole")
}

/// The core transform of `src` less `pred`, quantized.
pub fn quantize(src: &Strip, pred: &Strip, quant: &Quant) -> Levels {
	let coefficients = crate::api::forward16x4(src.as_flattened(), 16, pred.as_flattened(), 16)
		.expect("the fixed-size strip fits the Rattle forward kernel");
	let dc = coefficients.map(|it| it.raster()[0]);
	let levels = crate::api::quant16x4_round(coefficients, quant.qp, !quant.dc, quant.rounding)
		.expect("the encoder's quantizer is valid for the Rattle kernel");
	let mut out = Levels {
		rows: [[0; 16]; 4],
		dc,
		coded: 0,
	};
	for (b, levels) in levels.iter().enumerate() {
		let scan = levels.scan();
		let first = usize::from(!quant.dc);
		for i in first..16 {
			let at = usize::from(ZIGZAG[i]);
			out.rows[at / 4][4 * b + at % 4] = scan[i - first];
		}
		out.coded |= u8::from(levels.nonzero() != 0) << b;
	}
	out
}

#[cfg(test)]
pub mod test;
