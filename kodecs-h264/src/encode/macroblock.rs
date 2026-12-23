//! Macroblock analysis: each prediction mode's cost by SATD, then the chosen mode's
//! residual transformed, quantized, and reconstructed into the picture with the decoder's own
//! prediction and inverse transforms, so the reconstruction is what a decoder outputs.

mod inter;

use std::convert::Infallible;
use std::ops::ControlFlow;

use crate::decode::intra::{self, Edges};
use crate::decode::macroblock::{Context, Kind, Mb, raster};
use crate::decode::mc::{self, PAD, Plane};
use crate::decode::picture::{Motion, Picture};
use crate::decode::state::Mbs;
use crate::decode::tables::chroma_qp;
use crate::decode::transform::{self, FLAT_4X4};
use crate::syntax::Error;
use crate::syntax::write::BitWriter;

use super::MAX_MB_BITS;
use super::cavlc;
use super::intra::Predictions;
use super::kernels::{Block, Kernels, Levels, Quant};
use super::rows::{self, Around};
use super::slice::RowBits;
use super::transform::{quant_chroma_dc, quant_luma_dc};

/// A frame's samples, padded to whole macroblocks by repeating the last column and row.
#[derive(Debug, Default)]
pub struct Source {
	/// Y, Cb, and Cr.
	pub planes: [Vec<u8>; 3],
	/// Each plane's row stride, its padded width.
	pub strides: [usize; 3],
}

impl Source {
	/// The block at (`x`, `y`) of plane `index`.
	fn block(&self, index: usize, x: usize, y: usize) -> Block<'_> {
		Block {
			data: &self.planes[index][y * self.strides[index] + x..],
			stride: self.strides[index],
		}
	}
}

/// The index of sample (`x`, `y`) of a picture plane.
fn at(plane: &Plane, x: usize, y: usize) -> usize {
	(y + PAD) * plane.stride + x + PAD
}

/// The block at (`x`, `y`) of a picture plane.
fn block(plane: &Plane, x: usize, y: usize) -> Block<'_> {
	Block {
		data: &plane.data[at(plane, x, y)..],
		stride: plane.stride,
	}
}

/// A frame's luma complexity, the SATD rate control predicts its bits from. Each macroblock
/// takes the least of its diagonal 4x4 blocks' SATD against their means, a cheap stand-in for
/// intra prediction, and, with `reference`, its SATD against the reference at the best of a
/// whole-sample search: zero motion and the left and upper macroblocks' vectors, refined a sample
/// at a time while that helps. The diagonal is a quarter of its blocks: rate control learns how
/// this estimate scales to bits, so it needn't count every one.
///
/// Returns the sum so far after each row of macroblocks, the last the frame's, working on `threads`
/// threads.
pub fn complexity(
	kernels: Kernels,
	src: &Source,
	reference: Option<&Picture>,
	(width_mbs, height_mbs): (usize, usize),
	threads: usize,
) -> Vec<u64> {
	let mut sums = Vec::with_capacity(height_mbs);
	let mut total = 0;
	let ControlFlow::Continue(()) = rows::run(
		&mut vec![(); threads],
		width_mbs,
		height_mbs,
		|(), row| {
			let mut sum = 0;
			for mx in 0..width_mbs {
				let around = row.around()?;
				let vectors = [around.a, around.b].map(|mv| mv.copied().unwrap_or_default());
				let (cost, mv) = estimate(kernels, src, reference, (16 * mx, 16 * row.y), vectors);
				sum += u64::from(cost);
				row.push(mv);
			}
			Some(sum)
		},
		|(), _, sum| {
			total += sum;
			sums.push(total);
			ControlFlow::<Infallible>::Continue(())
		},
	);
	sums
}

/// The [`complexity`] of the macroblock at (`x0`, `y0`), and the vector it is at, given the left
/// and upper macroblocks'.
fn estimate(
	kernels: Kernels,
	src: &Source,
	reference: Option<&Picture>,
	(x0, y0): (usize, usize),
	[left, upper]: [[i32; 2]; 2],
) -> (u32, [i32; 2]) {
	let samples = src.block(0, x0, y0).diagonal();
	let mut flat = [0; 16];
	for (b, flat) in flat.as_chunks_mut::<4>().0.iter_mut().enumerate() {
		let sum: u32 = samples
			.iter()
			.flat_map(|row| &row[4 * b..4 * b + 4])
			.map(|&s| u32::from(s))
			.sum();
		*flat = [((sum + 8) / 16) as u8; 4];
	}
	let intra: u32 = kernels.satd(&samples, &[flat; 4]).iter().sum();
	let Some(reference) = reference else {
		return (intra, [0, 0]);
	};
	let plane = &reference.planes[0];
	// Within the padding motion compensation reads.
	let (pad, (w, h)) = (PAD as i32, (plane.width as i32, plane.height as i32));
	let range = [
		-pad - x0 as i32..=w + pad - 16 - x0 as i32,
		-pad - y0 as i32..=h + pad - 16 - y0 as i32,
	];
	let cost = |mv: [i32; 2]| {
		let start = (y0 as i32 + mv[1] + pad) as usize * plane.stride + (x0 as i32 + mv[0] + pad) as usize;
		let block = Block {
			data: &plane.data[start..],
			stride: plane.stride,
		};
		kernels.satd(&samples, &block.diagonal()).iter().sum::<u32>()
	};
	let within = |mv: &[i32; 2]| range[0].contains(&mv[0]) && range[1].contains(&mv[1]);
	let mut best = [[0, 0], left, upper]
		.into_iter()
		.filter(within)
		.map(|mv| (cost(mv), mv))
		.min()
		.unwrap_or((u32::MAX, [0, 0]));
	for _ in 0..SEARCH_STEPS {
		let [x, y] = best.1;
		let step = [[x - 1, y], [x + 1, y], [x, y - 1], [x, y + 1]]
			.into_iter()
			.filter(within)
			.map(|mv| (cost(mv), mv))
			.min()
			.filter(|step| step.0 < best.0);
		let Some(step) = step else { break };
		best = step;
	}
	(intra.min(best.0), best.1)
}

/// The most single-sample steps [`complexity`]'s search takes from its best candidate.
const SEARCH_STEPS: usize = 4;

/// Scales a 4x4 block's `levels`, from scan position 1 where the DC coefficient `dc` was coded
/// apart, and adds their inverse transform to the prediction at (`x`, `y`) of `plane`.
fn add(plane: &mut Plane, x: usize, y: usize, levels: &[i32; 16], qp: i32, dc: Option<i32>) -> Result<(), Error> {
	let mut d = [0; 16];
	transform::scale(levels, usize::from(dc.is_some()), qp, dc, &FLAT_4X4, &mut d)?;
	let (stride, start) = (plane.stride, at(plane, x, y));
	transform::add4x4(&d, &mut plane.data[start..], stride);
	Ok(())
}

/// `ue(v)`'s length for `value`.
fn ue_bits(value: u32) -> u32 {
	2 * (32 - (value + 1).leading_zeros()) - 1
}

/// How a macroblock is predicted, which its [`Mb`] codes relative to its neighbours.
#[derive(Debug, Clone, Copy)]
enum Prediction {
	/// From the reference at a vector in quarter samples.
	Inter([i32; 2]),
	/// From the picture, by each 4x4 block's mode in raster order.
	Intra([u8; 16]),
}

impl Prediction {
	/// What an intra macroblock other than `I_NxN` has its neighbours take its modes as: DC.
	const DC: Self = Self::Intra([2; 16]);
}

/// What a coded macroblock leaves for the macroblocks after it and the deblocking filter.
#[derive(Debug)]
pub struct Coded {
	/// Its vector, unless it is intra predicted.
	mv: Option<[i16; 2]>,
	/// The Intra 4x4 mode of each block in raster order, DC where it has none.
	modes: [u8; 16],
	/// `TotalCoeff` of its right blocks and its bottom ones, as [`Context`]'s `left` and `top`
	/// hold a neighbour's.
	right: [i8; 8],
	bottom: [i8; 8],
	/// Its last row of Y, Cb, and Cr samples, before the deblocking filter.
	luma: [u8; 16],
	chroma: [[u8; 8]; 2],
	/// [`Mbs::qp`] and [`Mbs::coded`].
	qp: i8,
	coded: u16,
}

impl Coded {
	/// Records macroblock `addr` of the picture `tag` for the deblocking filter and the next
	/// picture's motion search.
	pub fn store(&self, addr: usize, tag: u64, motion: &mut Motion, mbs: &mut Mbs) {
		motion.intra[addr] = self.mv.is_none();
		if let Some(mv) = self.mv {
			motion.mv[addr][0].fill(mv);
			motion.ref_idx[addr][0].fill(0);
			// All inter blocks share the previous picture, whose id only has to differ from none's 0,
			// as a P picture's tag does.
			motion.refs[addr][0].fill(tag);
		}
		mbs.uniform[addr] = self.mv.is_some();
		mbs.qp[addr] = self.qp;
		mbs.coded[addr] = self.coded;
	}
}

/// What coding one row of a picture's macroblocks needs.
pub struct Coder<'a> {
	/// The frame being coded.
	pub src: &'a Source,
	/// The picture a P picture predicts from.
	pub reference: Option<&'a Picture>,
	/// The row's index.
	pub y: usize,
	/// The row's reconstruction, before the deblocking filter, with the last samples of the row
	/// above over it.
	pub planes: &'a mut [Plane; 3],
	/// `QPY`.
	pub qp: i32,
	/// The weight of a bit against a unit of SATD.
	pub lambda: u32,
	/// `QPY`'s quantization of whole luma blocks, and of Intra 16x16's, whose DC is coded apart.
	pub luma: Quant,
	pub luma_ac: Quant,
	/// `QPC`'s quantization of chroma blocks, whose DC is coded apart.
	pub chroma_ac: Quant,
	pub kernels: Kernels,
	/// The decoder's interpolation kernels.
	pub mc: &'a mc::Kernels,
	/// Vertical motion limit in quarter samples.
	pub max_vmv: i32,
}

impl Coder<'_> {
	/// The source block at (`x`, `y`) of the row's part of plane `index`.
	fn source(&self, index: usize, x: usize, y: usize) -> Block<'_> {
		let height = if index == 0 { 16 } else { 8 };
		self.src.block(index, x, height * self.y + y)
	}

	/// Codes macroblock `mx` onto the end of the row's `bits`, returning what it leaves. `ctx` is any
	/// of the slice's, and `scratch` holds the macroblock until it is known to fit.
	pub fn write(
		&mut self,
		mx: usize,
		around: &Around<'_, Coded>,
		ctx: &Context,
		scratch: &mut BitWriter,
		bits: &mut RowBits,
	) -> Result<Coded, Error> {
		self.above(mx, around);
		let ctx = Context {
			left: around.a.map_or([-1; 8], |a| a.right),
			top: around.b.map_or([-1; 8], |b| b.bottom),
			..*ctx
		};
		scratch.clear();
		let coded = self.code(mx, around).and_then(|(mb, prediction)| {
			if mb.kind != Kind::Skip {
				cavlc::write(scratch, &ctx, &mb)?;
				if scratch.len() > MAX_MB_BITS {
					return Err(Error::Range);
				}
			}
			Ok((mb, prediction))
		});
		let (mb, prediction) = match coded {
			Err(Error::Range) => (self.pcm(mx), Prediction::DC),
			coded => coded?,
		};
		bits.push(&ctx, &mb, scratch)?;
		Ok(self.leave(mx, &mb, prediction))
	}

	/// The SATD of the luma prediction in the row of its macroblock at `x`.
	fn satd16(&self, x: usize) -> u32 {
		self.kernels.satd16(self.source(0, x, 0), block(&self.planes[0], x, 0))
	}

	/// Row `row` of 4x4 blocks of the macroblock at `x`, quantized from the luma prediction in the
	/// row.
	fn quantize_luma(&self, x: usize, row: usize, quant: &Quant) -> Levels {
		self.kernels.quantize(
			&self.source(0, x, 0).strip(4 * row),
			&block(&self.planes[0], x, 0).strip(4 * row),
			quant,
		)
	}

	/// Copies the samples macroblock `mx`'s prediction reads of the row above, past those the
	/// macroblock before it did, over the row.
	fn above(&mut self, mx: usize, around: &Around<'_, Coded>) {
		let first = if mx == 0 { around.b } else { None };
		for (mx, coded) in [(mx, first), (mx + 1, around.c)] {
			let Some(coded) = coded else { continue };
			let [luma, chroma @ ..] = &mut *self.planes;
			let start = at(luma, 16 * mx, 0) - luma.stride;
			luma.data[start..start + 16].copy_from_slice(&coded.luma);
			for (plane, samples) in chroma.iter_mut().zip(&coded.chroma) {
				let start = at(plane, 8 * mx, 0) - plane.stride;
				plane.data[start..start + 8].copy_from_slice(samples);
			}
		}
	}

	/// Chooses macroblock `mx`'s prediction, codes its residual, and reconstructs it, failing
	/// with `Range` where a coefficient leaves the range the decoder scales, which `I_PCM` codes
	/// instead.
	fn code(&mut self, mx: usize, around: &Around<'_, Coded>) -> Result<(Mb, Prediction), Error> {
		let x0 = 16 * mx;
		let inter = if let Some(reference) = self.reference {
			let motion = inter::Predictors::new(around);
			if self.probe_skip(x0, reference, motion.skip) {
				return Ok((Mb::new(), Prediction::Inter(motion.skip)));
			}
			Some(self.search(x0, reference, motion))
		} else {
			None
		};
		let edges = Edges {
			left: around.a.is_some(),
			top: around.b.is_some(),
			top_left: around.d.is_some(),
			top_right: false,
		};
		let mut best16 = (u32::MAX, 0);
		for mode in 0..4 {
			if intra::pred16x16(&mut self.planes[0], x0, 0, mode, edges).is_ok() {
				let cost = self.satd16(x0);
				best16 = best16.min((cost, mode));
			}
		}
		let limit = inter
			.as_ref()
			.map_or(best16.0, |candidate| candidate.cost.min(best16.0));
		// 4x4 modes rarely save a third of 16x16's cost, so past that inter's lead stands.
		let settled = inter
			.as_ref()
			.is_some_and(|candidate| candidate.cost + candidate.cost / 2 < best16.0);
		let intra4x4 = if settled {
			None
		} else {
			self.intra4x4(x0, around, limit)?
		};
		let (mut mb, prediction) = match intra4x4 {
			Some((mb, modes)) => (mb, Prediction::Intra(modes)),
			None => {
				if let Some(candidate) = inter
					&& candidate.cost <= best16.0
				{
					return Ok((self.inter(x0, &candidate)?, Prediction::Inter(candidate.mv)));
				}
				(self.intra16x16(x0, best16.1, edges)?, Prediction::DC)
			}
		};
		self.chroma(x0 / 2, edges, &mut mb)?;
		Ok((mb, prediction))
	}

	/// Codes the luma of the macroblock at `x0` as `I_NxN`, each 4x4 block predicted with its
	/// cheapest mode and reconstructed before the next, stopping once another mode wins.
	fn intra4x4(&mut self, x0: usize, around: &Around<'_, Coded>, limit: u32) -> Result<Option<(Mb, [u8; 16])>, Error> {
		let mut mb = Mb::new();
		mb.kind = Kind::INxN;
		// x264's estimate of what coding sixteen modes and their residuals costs over one.
		let mut cost = 24 * self.lambda;
		let mut modes = [2u8; 16];
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| n.is_some());
		for blk in 0..16 {
			let at = raster(blk);
			let (bx, by) = (at % 4, at / 4);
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
			let edges = Edges::block(blk, 1, neighbours);
			let (x, y) = (x0 + 4 * bx, 4 * by);
			let predictions = Predictions::new(&self.planes[0], x, y, edges);
			let samples = self.source(0, x, y).repeated();
			let mut best = (u32::MAX, 2);
			for (i, strip) in predictions.strips().iter().enumerate() {
				for (j, satd) in self.kernels.satd(&samples, strip).into_iter().enumerate() {
					let mode = (4 * i + j) as u8;
					if predictions.allowed >> mode & 1 != 0 {
						let bits = if mode == predicted { 1 } else { 4 };
						best = best.min((satd + bits * self.lambda, mode));
					}
				}
			}
			let mode = best.1;
			cost += best.0;
			if cost > limit {
				return Ok(None);
			}
			modes[at] = mode;
			mb.rem_modes[blk] = match mode {
				_ if mode == predicted => -1,
				_ if mode < predicted => mode as i8,
				_ => mode as i8 - 1,
			};
			let plane = &mut self.planes[0];
			let start = self::at(plane, x, y);
			for row in 0..4 {
				let start = start + row * plane.stride;
				plane.data[start..start + 4].copy_from_slice(predictions.row(mode.into(), row));
			}
			let strip = &predictions.strips()[usize::from(mode) / 4];
			let levels = self.kernels.quantize(&samples, strip, &self.luma);
			self.luma4x4(&mut mb, at, &levels, usize::from(mode) % 4, x, y)?;
		}
		Ok(Some((mb, modes)))
	}

	/// Codes the 4x4 luma block at (`x`, `y`), `at` in the macroblock's raster order, whose levels
	/// are block `b` of `levels`, DC included, as I_NxN and P_L0_16x16 both do.
	fn luma4x4(&mut self, mb: &mut Mb, at: usize, levels: &Levels, b: usize, x: usize, y: usize) -> Result<(), Error> {
		// `raster` is its own inverse.
		let blk = raster(at);
		mb.total[at] = levels.scan(b, 0, &mut mb.luma[blk]);
		if mb.total[at] > 0 {
			mb.cbp |= 1 << (blk / 4);
			add(&mut self.planes[0], x, y, &mb.luma[blk], self.qp, None)?;
		}
		Ok(())
	}

	/// Codes the luma of the macroblock at `x0` as Intra 16x16 with `mode`.
	fn intra16x16(&mut self, x0: usize, mode: u8, edges: Edges) -> Result<Mb, Error> {
		let mut mb = Mb::new();
		mb.kind = Kind::I16x16(mode);
		intra::pred16x16(&mut self.planes[0], x0, 0, mode, edges)?;
		let mut dc = [0; 16];
		for row in 0..4 {
			let levels = self.quantize_luma(x0, row, &self.luma_ac);
			dc[4 * row..4 * row + 4].copy_from_slice(&levels.dc);
			for b in 0..4 {
				let at = 4 * row + b;
				mb.total[at] = levels.scan(b, 1, &mut mb.luma[raster(at)]);
			}
		}
		if mb.total[..16].iter().any(|&t| t > 0) {
			mb.cbp = 15;
		}
		quant_luma_dc(&dc, self.qp, &mut mb.dc);
		transform::luma_dc(&mb.dc, self.qp, FLAT_4X4[0], &mut dc)?;
		for (at, dc) in dc.into_iter().enumerate() {
			if dc == 0 && mb.total[at] == 0 {
				continue;
			}
			let (x, y) = (x0 + 4 * (at % 4), 4 * (at / 4));
			add(&mut self.planes[0], x, y, &mb.luma[raster(at)], self.qp, Some(dc))?;
		}
		Ok(mb)
	}

	/// Chooses the prediction of both chroma blocks at `x0` by their summed SATD, then codes and reconstructs
	/// their residuals.
	fn chroma(&mut self, x0: usize, edges: Edges, mb: &mut Mb) -> Result<(), Error> {
		let mut best = (u32::MAX, 0);
		for mode in 0..4 {
			let mut cost = ue_bits(mode.into()) * self.lambda;
			for c in 1..3 {
				if intra::pred_chroma(&mut self.planes[c], x0, 0, mode, edges).is_err() {
					cost = u32::MAX;
					break;
				}
				let (src, pred) = (self.source(c, x0, 0), block(&self.planes[c], x0, 0));
				cost += self.kernels.satd(&src.quarters(), &pred.quarters()).iter().sum::<u32>();
			}
			best = best.min((cost, mode));
		}
		mb.chroma_mode = best.1;
		for c in 1..3 {
			intra::pred_chroma(&mut self.planes[c], x0, 0, mb.chroma_mode, edges)?;
		}
		self.chroma_residual(x0, mb)
	}

	/// Separate quantization so a skip probe can test both DC and AC without reconstruction.
	fn quant_chroma(&self, x0: usize, mb: &mut Mb) {
		let qpc = chroma_qp(self.qp);
		let mut chroma = 0;
		for c in 0..2 {
			let levels = self.kernels.quantize(
				&self.source(1 + c, x0, 0).quarters(),
				&block(&self.planes[1 + c], x0, 0).quarters(),
				&self.chroma_ac,
			);
			for b in 0..4 {
				mb.total[16 + 4 * c + b] = levels.scan(b, 1, &mut mb.chroma_ac[c][b]);
			}
			if levels.coded != 0 {
				chroma = 2;
			}
			if quant_chroma_dc(&levels.dc, qpc, &mut mb.chroma_dc[c]) > 0 {
				chroma = chroma.max(1);
			}
		}
		mb.cbp |= chroma << 4;
	}

	fn chroma_residual(&mut self, x0: usize, mb: &mut Mb) -> Result<(), Error> {
		self.quant_chroma(x0, mb);
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let qpc = chroma_qp(self.qp);
		for c in 0..2 {
			let plane = &mut self.planes[1 + c];
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, FLAT_4X4[0])?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let (x, y) = (x0 + 4 * (blk % 2), 4 * (blk / 2));
				add(plane, x, y, &mb.chroma_ac[c][blk], qpc, Some(dc))?;
			}
		}
		Ok(())
	}

	/// Codes macroblock `mx` as `I_PCM`, its source samples copied into the row.
	fn pcm(&mut self, mx: usize) -> Mb {
		let mut mb = Mb::new();
		mb.kind = Kind::Pcm;
		mb.total = [16; 24];
		let mut n = 0;
		for (index, size) in [(0, 16), (1, 8), (2, 8)] {
			for row in 0..size {
				let samples = &self.src.block(index, size * mx, size * self.y + row).data[..size];
				mb.pcm[n..n + size].copy_from_slice(samples);
				let plane = &mut self.planes[index];
				let start = at(plane, size * mx, row);
				plane.data[start..start + size].copy_from_slice(samples);
				n += size;
			}
		}
		mb
	}

	/// What macroblock `mx`, coded as `mb` with `prediction`, leaves.
	fn leave(&self, mx: usize, mb: &Mb, prediction: Prediction) -> Coded {
		let (mv, modes) = match prediction {
			Prediction::Inter(mv) => (Some(mv.map(|v| v as i16)), [2; 16]),
			Prediction::Intra(modes) => (None, modes),
		};
		debug_assert_eq!(mv.is_none(), mb.kind.intra());
		let [luma, cb, cr] = &*self.planes;
		let total = |at: usize| mb.total[at] as i8;
		Coded {
			mv,
			modes,
			right: [3, 7, 11, 15, 17, 19, 21, 23].map(total),
			bottom: [12, 13, 14, 15, 18, 19, 22, 23].map(total),
			luma: luma.data[at(luma, 16 * mx, 15)..][..16].try_into().expect("a row"),
			chroma: [cb, cr].map(|plane| plane.data[at(plane, 8 * mx, 7)..][..8].try_into().expect("a row")),
			qp: if mb.kind == Kind::Pcm { 0 } else { self.qp as i8 },
			coded: (0..16).fold(0, |coded, blk| coded | u16::from(mb.total[blk] > 0) << blk),
		}
	}
}
