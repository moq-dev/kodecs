//! The High profile's 8x8 transform: Intra 8x8 prediction, and which transform an inter macroblock's luma takes, by the
//! squared error and CABAC bits of each.

use super::{Around, Coded, Coder, at, block, start};
use crate::decode::intra::{self, Edges};
use crate::decode::macroblock::{Kind, Mb, raster};
use crate::decode::mc::Plane;
use crate::encode::kernels::{self, Block, Quant};
use crate::syntax::Error;

/// A flat scaling matrix.
const FLAT_8X8: [u8; 64] = [16; 64];

/// What Intra 8x8 adds to its SATD, in bits, for the residual it tends to code where Intra 16x16 codes none. Of 0, 6 and
/// 12, 6 did best on kodecs-h264-reference's sources, by under 1% of BD-rate.
const INTRA_8X8: u32 = 6;

/// The levels of an 8x8 block as [`Mb::luma`] holds them: four rows of 16 in raster order.
type Levels8 = [[i32; 16]; 4];

/// A luma macroblock's samples, row by row.
type Samples = [[u8; 16]; 16];

/// What a macroblock's luma codes, and its reconstruction.
struct Luma {
	levels: [[i32; 16]; 16],
	total: [u8; 16],
	/// The quadrants with a level other than 0.
	cbp: u8,
	samples: Samples,
}

impl Luma {
	/// A prediction with no residual.
	fn new(samples: Samples) -> Self {
		Self {
			levels: [[0; 16]; 16],
			total: [0; 16],
			cbp: 0,
			samples,
		}
	}

	/// What `mb` codes, and `samples`, which it reconstructs.
	fn of(mb: &Mb, samples: Samples) -> Self {
		Self {
			levels: mb.luma,
			total: std::array::from_fn(|at| mb.total[at]),
			cbp: mb.cbp & 15,
			samples,
		}
	}

	/// Codes this in `mb`, and puts the reconstruction at `x0` of the row.
	fn store(&self, mb: &mut Mb, plane: &mut Plane, x0: usize) {
		mb.luma = self.levels;
		mb.total[..16].copy_from_slice(&self.total);
		mb.cbp = mb.cbp & !15 | self.cbp;
		let (stride, start) = (plane.stride, at(plane, x0, 0));
		for (y, row) in self.samples.iter().enumerate() {
			plane.data[start + y * stride..][..16].copy_from_slice(row);
		}
	}

	/// Leaves quadrant `q` as `prediction`, with no residual.
	fn clear(&mut self, q: usize, prediction: &Samples) {
		self.cbp &= !(1 << q);
		let (x, y) = (8 * (q % 2), 8 * (q / 2));
		for blk in 4 * q..4 * q + 4 {
			self.levels[blk] = [0; 16];
			self.total[raster(blk)] = 0;
		}
		for (out, row) in self.samples[y..y + 8].iter_mut().zip(&prediction[y..y + 8]) {
			out[x..x + 8].copy_from_slice(&row[x..x + 8]);
		}
	}
}

/// The samples of the macroblock at `x0` of the row.
fn samples(plane: &Plane, x0: usize) -> Samples {
	let block = block(plane, x0, 0);
	std::array::from_fn(|y| *block.row(y))
}

/// The squared error of quadrant `q` of `got` against `want`'s.
fn error(want: Block<'_>, got: &Samples, q: usize) -> u32 {
	let (x, y) = (8 * (q % 2), 8 * (q / 2));
	(y..y + 8)
		.map(|y| {
			let (want, got) = (&want.row::<16>(y)[x..x + 8], &got[y][x..x + 8]);
			want.iter()
				.zip(got)
				.map(|(&a, &b)| {
					let d = i32::from(a) - i32::from(b);
					(d * d) as u32
				})
				.sum::<u32>()
		})
		.sum()
}

/// The levels of the 8x8 block `src` less `pred`, unless all are 0.
pub(super) fn quantize8(src: Block<'_>, pred: Block<'_>, quant: &Quant) -> Option<Levels8> {
	let coefficients =
		crate::api::forward8x8(src.data, src.stride, pred.data, pred.stride).expect("the blocks are whole");
	let levels =
		crate::api::quant8x8(&coefficients, quant.qp, quant.rounding).expect("the encoder's quantizer is valid");
	levels.coded.then_some(levels.raster)
}

/// An 8x8 block's `coded_block_flag` is taken as 1, in each of its 4x4 blocks (7.3.5.3.3).
fn mark(total: &mut [u8], q: usize) {
	for blk in 4 * q..4 * q + 4 {
		total[raster(blk)] = 1;
	}
}

impl Coder<'_> {
	/// The cost of `error` and `bits`, in 256ths, of residual.
	fn distortion(&self, error: u32, bits: u32) -> u64 {
		(u64::from(error) << 16) + u64::from(self.step.error) * u64::from(bits)
	}

	/// The bits of the luma residual of quadrant `q`.
	fn residual_bits(&self, luma: &Luma, q: usize, transform_8x8: bool) -> u32 {
		if luma.cbp >> q & 1 == 0 {
			return 0;
		}
		let blocks: &Levels8 = luma.levels.as_chunks().0[q..][..1].first().expect("a quadrant");
		if transform_8x8 {
			self.bits.block8(blocks)
		} else {
			blocks.iter().map(|levels| self.bits.block4(levels)).sum()
		}
	}

	/// Codes the luma of the inter macroblock at `x0` from its prediction in the row, by whichever transform costs
	/// less, leaving out each quadrant whose residual costs more than it saves.
	pub(super) fn inter_luma(&mut self, x0: usize, mb: &mut Mb) -> Result<(), Error> {
		let prediction = samples(&self.planes[0], x0);
		self.inter_luma4(x0, mb)?;
		let small = Luma::of(mb, samples(&self.planes[0], x0));
		let large = self.inter_luma8(x0, &prediction)?;
		if small.cbp | large.cbp == 0 {
			return Ok(());
		}
		let src = self.source(0, x0, 0);
		let alone: [u64; 4] = std::array::from_fn(|q| {
			self.distortion(
				if (small.cbp | large.cbp) >> q & 1 != 0 {
					error(src, &prediction, q)
				} else {
					0
				},
				0,
			)
		});
		let mut best: Option<(u64, Luma, bool)> = None;
		for (mut luma, transform_8x8) in [(small, false), (large, true)] {
			let mut cost = 0;
			for (q, &alone) in alone.iter().enumerate() {
				let mut own = alone;
				if luma.cbp >> q & 1 != 0 {
					let bits = self.residual_bits(&luma, q, transform_8x8);
					own = self.distortion(error(src, &luma.samples, q), bits);
					if own >= alone {
						luma.clear(q, &prediction);
						own = alone;
					}
				}
				cost += own;
			}
			if best.as_ref().is_none_or(|best| cost < best.0) {
				best = Some((cost, luma, transform_8x8));
			}
		}
		let (_, luma, transform_8x8) = best.expect("two transforms");
		luma.store(mb, &mut self.planes[0], x0);
		mb.transform_8x8 = transform_8x8 && luma.cbp != 0;
		Ok(())
	}

	/// The residual by 8x8 transforms.
	fn inter_luma8(&self, x0: usize, prediction: &Samples) -> Result<Luma, Error> {
		let mut luma = Luma::new(*prediction);
		for q in 0..4 {
			let (x, y) = (8 * (q % 2), 8 * (q / 2));
			let pred = Block {
				data: &prediction.as_flattened()[16 * y + x..],
				stride: 16,
			};
			if let Some(levels) = quantize8(self.source(0, x0 + x, y), pred, &self.step.inter) {
				let out = &mut luma.samples.as_flattened_mut()[16 * y + x..];
				crate::api::add_block8(levels, FLAT_8X8, self.step.qp, out, 16)?;
				luma.levels[4 * q..4 * q + 4].copy_from_slice(&levels);
				luma.cbp |= 1 << q;
				mark(&mut luma.total, q);
			}
		}
		Ok(luma)
	}

	/// Codes the luma of the macroblock at `x0` as `I_NxN` in 8x8 or 4x4 blocks, or neither where that costs over
	/// `limit`.
	pub(super) fn intra_nxn(
		&mut self,
		x0: usize,
		around: &Around<'_, Coded>,
		limit: u32,
		mb: &mut Mb,
	) -> Result<Option<[u8; 16]>, Error> {
		let Some((modes8, _)) = self.intra8x8(x0, around, limit, mb)? else {
			return self.intra4x4(x0, around, limit, mb);
		};
		let large = Luma::of(mb, samples(&self.planes[0], x0));
		let rem_modes = mb.rem_modes;
		// A camera's blocks that code well by 8x8 don't gain from 4x4, but drawn edges do.
		let drawn = self.src.rendered || self.source(0, x0, 0).drawn();
		let modes4 = if drawn {
			self.intra4x4(x0, around, limit, mb)?
		} else {
			None
		};
		if let Some(modes4) = modes4 {
			let small = Luma::of(mb, samples(&self.planes[0], x0));
			let src = self.source(0, x0, 0);
			let cost = |luma: &Luma, transform_8x8: bool, syntax: u32| {
				let (mut errors, mut bits) = (0, 256 * syntax);
				for q in 0..4 {
					errors += error(src, &luma.samples, q);
					bits += self.residual_bits(luma, q, transform_8x8);
				}
				self.distortion(errors, bits)
			};
			let syntax = |rem: &[i8]| rem.iter().map(|&rem| if rem < 0 { 1 } else { 4 }).sum();
			if cost(&small, false, syntax(&mb.rem_modes)) < cost(&large, true, syntax(&rem_modes[..4])) {
				return Ok(Some(modes4));
			}
		}
		start(mb, Kind::INxN);
		mb.transform_8x8 = true;
		mb.rem_modes = rem_modes;
		large.store(mb, &mut self.planes[0], x0);
		Ok(Some(modes8))
	}

	/// Codes the luma of the macroblock at `x0` as Intra 8x8, as [`intra4x4`](Self::intra4x4) does in 4x4 blocks.
	fn intra8x8(
		&mut self,
		x0: usize,
		around: &Around<'_, Coded>,
		limit: u32,
		mb: &mut Mb,
	) -> Result<Option<([u8; 16], u32)>, Error> {
		start(mb, Kind::INxN);
		mb.transform_8x8 = true;
		let mut cost = INTRA_8X8 * self.step.lambda + self.weigh(self.bits.intra);
		let mut modes = [2u8; 16];
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| n.is_some());
		for q in 0..4 {
			let blk = 4 * q;
			let at = raster(blk);
			let (bx, by) = (at % 4, at / 4);
			// A macroblock of 4x4 blocks gives the mode of its second along the edge (8.3.2.1): the upper of those
			// to the left, the left of those above.
			let a = if bx > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| Some(a.modes[3 + 4 * by]))
			};
			let b = if by > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| Some(b.modes[12 + bx]))
			};
			let predicted = intra::predicted4x4(a, b);
			let edges = Edges::block(blk, 2, neighbours);
			let (x, y) = (x0 + 4 * bx, 4 * by);
			let mut best = (u32::MAX, 2);
			for mode in 0..9 {
				if intra::pred8x8(&mut self.planes[0], x, y, mode, edges).is_ok() {
					let satd = kernels::satd8(self.source(0, x, y), block(&self.planes[0], x, y));
					let bits = if mode == predicted { 1 } else { 4 };
					best = best.min((satd + bits * self.step.lambda, mode));
				}
			}
			let mode = best.1;
			cost += best.0;
			if cost > limit {
				return Ok(None);
			}
			for at in [at, at + 1, at + 4, at + 5] {
				modes[at] = mode;
			}
			mb.rem_modes[q] = super::remaining(mode, predicted);
			intra::pred8x8(&mut self.planes[0], x, y, mode, edges)?;
			let pred = block(&self.planes[0], x, y);
			if let Some(levels) = quantize8(self.source(0, x, y), pred, &self.step.luma) {
				let (start, plane) = (super::at(&self.planes[0], x, y), &mut self.planes[0]);
				crate::api::add_block8(levels, FLAT_8X8, self.step.qp, &mut plane.data[start..], plane.stride)?;
				mb.luma[blk..blk + 4].copy_from_slice(&levels);
				mb.cbp |= 1 << q;
				mark(&mut mb.total, q);
			}
		}
		Ok(Some((modes, cost)))
	}
}
