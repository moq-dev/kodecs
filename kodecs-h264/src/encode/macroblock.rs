//! Macroblock analysis: each prediction mode's cost by SATD, then the chosen mode's
//! residual transformed, quantized, and reconstructed into the picture with the decoder's own
//! prediction and inverse transforms, so the reconstruction is what a decoder outputs.

mod inter;

use crate::decode::intra::{self, Edges};
use crate::decode::macroblock::{Kind, Mb, raster};
use crate::decode::mc::{self, PAD, Plane};
use crate::decode::picture::Picture;
use crate::decode::state::Mbs;
use crate::decode::tables::chroma_qp;
use crate::decode::transform::{self, FLAT_4X4};
use crate::syntax::Error;

use super::intra::Predictions;
use super::kernels::{Block, Kernels, Levels, Quant};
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
/// Returns the sum so far after each row of macroblocks, the last the frame's.
pub fn complexity(
	kernels: Kernels,
	src: &Source,
	reference: Option<&Picture>,
	width_mbs: usize,
	height_mbs: usize,
) -> Vec<u64> {
	let mut sums = Vec::with_capacity(height_mbs);
	let mut vectors = vec![[0i32; 2]; width_mbs];
	let mut sum = 0;
	for addr in 0..width_mbs * height_mbs {
		let (mx, my) = (addr % width_mbs, addr / width_mbs);
		if mx == 0 && my > 0 {
			sums.push(sum);
		}
		let (x0, y0) = (16 * mx, 16 * my);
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
			sum += u64::from(intra);
			continue;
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
		let left = if mx > 0 { vectors[mx - 1] } else { [0, 0] };
		let mut best = [[0, 0], left, vectors[mx]]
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
		vectors[mx] = best.1;
		sum += u64::from(intra.min(best.0));
	}
	sums.push(sum);
	sums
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

/// What coding one picture's macroblocks needs.
pub struct Coder<'a> {
	/// The frame being coded.
	pub src: &'a Source,
	/// Its reconstruction, which prediction reads.
	pub pic: &'a mut Picture,
	/// The macroblocks coded so far, for prediction and the deblocking filter.
	pub mbs: &'a mut Mbs,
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

/// The neighbours A, B, C, and D (6.4.9) of a macroblock, by address, where in the picture: one
/// slice holds it all.
#[derive(Debug, Clone, Copy)]
struct Around {
	a: Option<usize>,
	b: Option<usize>,
	c: Option<usize>,
	d: Option<usize>,
}

impl Coder<'_> {
	fn around(&self, addr: usize) -> Around {
		let width = self.mbs.width;
		let x = addr % width;
		Around {
			a: (x > 0).then(|| addr - 1),
			b: addr.checked_sub(width),
			c: (x + 1 < width).then(|| addr.checked_sub(width - 1)).flatten(),
			d: (x > 0).then(|| addr.checked_sub(width + 1)).flatten(),
		}
	}

	/// The top-left luma sample of macroblock `addr`.
	fn origin(&self, addr: usize) -> (usize, usize) {
		(16 * (addr % self.mbs.width), 16 * (addr / self.mbs.width))
	}

	/// The SATD of the luma prediction in the picture of the macroblock at (`x`, `y`).
	fn satd16(&self, x: usize, y: usize) -> u32 {
		self.kernels
			.satd16(self.src.block(0, x, y), block(&self.pic.planes[0], x, y))
	}

	/// Row `row` of 4x4 blocks of the macroblock at (`x`, `y`), quantized from the luma
	/// prediction in the picture.
	fn quantize_luma(&self, x: usize, y: usize, row: usize, quant: &Quant) -> Levels {
		self.kernels.quantize(
			&self.src.block(0, x, y).strip(4 * row),
			&block(&self.pic.planes[0], x, y).strip(4 * row),
			quant,
		)
	}

	/// Chooses macroblock `addr`'s prediction, codes its residual, and reconstructs it, failing
	/// with `Range` where a coefficient leaves the range the decoder scales, which `I_PCM` codes
	/// instead.
	pub fn code(&mut self, addr: usize, reference: Option<&Picture>) -> Result<(Mb, Option<[i32; 2]>), Error> {
		let around = self.around(addr);
		let inter = if let Some(reference) = reference {
			let motion = inter::Predictors::new(&self.pic.motion, &around);
			if self.probe_skip(addr, reference, motion.skip) {
				return Ok((Mb::new(), Some(motion.skip)));
			}
			Some(self.search(addr, reference, motion))
		} else {
			None
		};
		let edges = Edges {
			left: around.a.is_some(),
			top: around.b.is_some(),
			top_left: around.d.is_some(),
			top_right: false,
		};
		let (x0, y0) = self.origin(addr);
		let mut best16 = (u32::MAX, 0);
		for mode in 0..4 {
			if intra::pred16x16(&mut self.pic.planes[0], x0, y0, mode, edges).is_ok() {
				let cost = self.satd16(x0, y0);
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
			self.intra4x4(addr, &around, limit)?
		};
		let mut mb = match intra4x4 {
			Some(mb) => mb,
			None => {
				if let Some(candidate) = inter
					&& candidate.cost <= best16.0
				{
					return Ok((self.inter(addr, &candidate)?, Some(candidate.mv)));
				}
				self.intra16x16(addr, best16.1, edges)?
			}
		};
		self.chroma(addr, edges, &mut mb)?;
		Ok((mb, None))
	}

	/// Codes the luma of macroblock `addr` as `I_NxN`, each 4x4 block predicted with its
	/// cheapest mode and reconstructed before the next, stopping once another mode wins.
	fn intra4x4(&mut self, addr: usize, around: &Around, limit: u32) -> Result<Option<Mb>, Error> {
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::INxN;
		// x264's estimate of what coding sixteen modes and their residuals costs over one.
		let mut cost = 24 * self.lambda;
		let mut modes = [2u8; 16];
		let mode_of = |mbs: &Mbs, n: usize, at: usize| Some(if mbs.i_nxn[n] { mbs.modes[n][at] } else { 2 });
		let neighbours = [around.a, around.b, around.c, around.d].map(|n| n.is_some());
		for blk in 0..16 {
			let at = raster(blk);
			let (bx, by) = (at % 4, at / 4);
			let a = if bx > 0 {
				Some(Some(modes[at - 1]))
			} else {
				around.a.map(|a| mode_of(self.mbs, a, 3 + 4 * by))
			};
			let b = if by > 0 {
				Some(Some(modes[at - 4]))
			} else {
				around.b.map(|b| mode_of(self.mbs, b, 12 + bx))
			};
			let predicted = intra::predicted4x4(a, b);
			let edges = Edges::block(blk, 1, neighbours);
			let (x, y) = (x0 + 4 * bx, y0 + 4 * by);
			let plane = &mut self.pic.planes[0];
			let predictions = Predictions::new(plane, x, y, edges);
			let samples = self.src.block(0, x, y).repeated();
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
			let start = self::at(plane, x, y);
			for row in 0..4 {
				let start = start + row * plane.stride;
				plane.data[start..start + 4].copy_from_slice(predictions.row(mode.into(), row));
			}
			let strip = &predictions.strips()[usize::from(mode) / 4];
			let levels = self.kernels.quantize(&samples, strip, &self.luma);
			self.luma4x4(&mut mb, at, &levels, usize::from(mode) % 4, x, y)?;
		}
		self.mbs.modes[addr] = modes;
		Ok(Some(mb))
	}

	/// Codes the 4x4 luma block at (`x`, `y`), `at` in the macroblock's raster order, whose levels
	/// are block `b` of `levels`, DC included, as I_NxN and P_L0_16x16 both do.
	fn luma4x4(&mut self, mb: &mut Mb, at: usize, levels: &Levels, b: usize, x: usize, y: usize) -> Result<(), Error> {
		// `raster` is its own inverse.
		let blk = raster(at);
		mb.total[at] = levels.scan(b, 0, &mut mb.luma[blk]);
		if mb.total[at] > 0 {
			mb.cbp |= 1 << (blk / 4);
			add(&mut self.pic.planes[0], x, y, &mb.luma[blk], self.qp, None)?;
		}
		Ok(())
	}

	/// Codes the luma of macroblock `addr` as Intra 16x16 with `mode`.
	fn intra16x16(&mut self, addr: usize, mode: u8, edges: Edges) -> Result<Mb, Error> {
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::I16x16(mode);
		intra::pred16x16(&mut self.pic.planes[0], x0, y0, mode, edges)?;
		let mut dc = [0; 16];
		for row in 0..4 {
			let levels = self.quantize_luma(x0, y0, row, &self.luma_ac);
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
			let (x, y) = (x0 + 4 * (at % 4), y0 + 4 * (at / 4));
			add(&mut self.pic.planes[0], x, y, &mb.luma[raster(at)], self.qp, Some(dc))?;
		}
		Ok(mb)
	}

	/// Chooses both chroma blocks' prediction by their summed SATD, then codes and reconstructs
	/// their residuals.
	fn chroma(&mut self, addr: usize, edges: Edges, mb: &mut Mb) -> Result<(), Error> {
		let (x0, y0) = self.origin(addr);
		let (x0, y0) = (x0 / 2, y0 / 2);
		let mut best = (u32::MAX, 0);
		for mode in 0..4 {
			let mut cost = ue_bits(mode.into()) * self.lambda;
			for c in 1..3 {
				if intra::pred_chroma(&mut self.pic.planes[c], x0, y0, mode, edges).is_err() {
					cost = u32::MAX;
					break;
				}
				let (src, pred) = (self.src.block(c, x0, y0), block(&self.pic.planes[c], x0, y0));
				cost += self.kernels.satd(&src.quarters(), &pred.quarters()).iter().sum::<u32>();
			}
			best = best.min((cost, mode));
		}
		mb.chroma_mode = best.1;
		for c in 1..3 {
			intra::pred_chroma(&mut self.pic.planes[c], x0, y0, mb.chroma_mode, edges)?;
		}
		self.chroma_residual(addr, mb)
	}

	/// Separate quantization so a skip probe can test both DC and AC without reconstruction.
	fn quant_chroma(&self, addr: usize, mb: &mut Mb) {
		let (x, y) = self.origin(addr);
		let (x0, y0) = (x / 2, y / 2);
		let qpc = chroma_qp(self.qp);
		let mut chroma = 0;
		for c in 0..2 {
			let levels = self.kernels.quantize(
				&self.src.block(1 + c, x0, y0).quarters(),
				&block(&self.pic.planes[1 + c], x0, y0).quarters(),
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

	fn chroma_residual(&mut self, addr: usize, mb: &mut Mb) -> Result<(), Error> {
		self.quant_chroma(addr, mb);
		if mb.cbp >> 4 == 0 {
			return Ok(());
		}
		let (x, y) = self.origin(addr);
		let (x0, y0) = (x / 2, y / 2);
		let qpc = chroma_qp(self.qp);
		for c in 0..2 {
			let plane = &mut self.pic.planes[1 + c];
			let dc = transform::chroma_dc(&mb.chroma_dc[c], qpc, FLAT_4X4[0])?;
			for (blk, dc) in dc.into_iter().enumerate() {
				if dc == 0 && mb.total[16 + 4 * c + blk] == 0 {
					continue;
				}
				let (x, y) = (x0 + 4 * (blk % 2), y0 + 4 * (blk / 2));
				add(plane, x, y, &mb.chroma_ac[c][blk], qpc, Some(dc))?;
			}
		}
		Ok(())
	}

	/// Codes macroblock `addr` as `I_PCM`, its source samples copied into the picture.
	pub fn pcm(&mut self, addr: usize) -> Mb {
		let (x0, y0) = self.origin(addr);
		let mut mb = Mb::new();
		mb.kind = Kind::Pcm;
		mb.total = [16; 24];
		let mut n = 0;
		for (index, size) in [(0, 16), (1, 8), (2, 8)] {
			let (x, y) = if index == 0 { (x0, y0) } else { (x0 / 2, y0 / 2) };
			let plane = &mut self.pic.planes[index];
			for row in 0..size {
				let samples = &self.src.block(index, x, y + row).data[..size];
				mb.pcm[n..n + size].copy_from_slice(samples);
				let start = at(plane, x, y + row);
				plane.data[start..start + size].copy_from_slice(samples);
				n += size;
			}
		}
		mb
	}

	/// Records what later macroblocks and the deblocking filter read of macroblock `addr`.
	pub fn store(&mut self, addr: usize, mb: &Mb, mv: Option<[i32; 2]>) {
		let motion = &mut self.pic.motion;
		motion.intra[addr] = mb.kind.intra();
		debug_assert_eq!(mv.is_none(), motion.intra[addr]);
		if let Some(mv) = mv {
			motion.mv[addr][0].fill(mv.map(|v| v as i16));
			motion.ref_idx[addr][0].fill(0);
			// All inter blocks share the previous picture. Its tag plus one is nonzero.
			motion.refs[addr][0].fill(self.pic.tag);
		}
		let mbs = &mut *self.mbs;
		mbs.i_nxn[addr] = mb.kind == Kind::INxN;
		mbs.uniform[addr] = mv.is_some();
		mbs.qp[addr] = if mb.kind == Kind::Pcm { 0 } else { self.qp as i8 };
		mbs.total[addr] = mb.total;
		mbs.coded[addr] = (0..16).fold(0, |coded, blk| coded | u16::from(mb.total[blk] > 0) << blk);
		mbs.cbp[addr] = if mb.kind == Kind::Pcm { 0x2f } else { mb.cbp };
		mbs.chroma_mode[addr] = mb.chroma_mode;
	}
}
