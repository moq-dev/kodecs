//! kodecs-h265's coding tree units against FFmpeg's samples.
//!
//! kodecs-h265 parses slice data but doesn't reconstruct pictures yet, and FFmpeg doesn't export
//! what it parses, so the two meet at the samples of intra coding units: this predicts each of their
//! blocks from FFmpeg's own samples around it (8.4.4.2), adds the residual of the levels
//! kodecs-h265 read (8.6), and compares the result with FFmpeg's block. A wrong mode, split,
//! level, QP, transform skip, bypass or PCM sample shows in the block that has it, and nowhere
//! else. FFmpeg leaves out the in-loop filters, whose output intra prediction never reads.
//!
//! It says nothing of what inter coding units predict from, of their residual, or of sample
//! adaptive offsets, where a wrong value only shows if it desynchronizes the arithmetic decoder and
//! fails the slice. kodecs-h265's own tests write those with an encoder and read them back.
//!
//! The reconstruction is written from the specification for clarity, with the names it uses.

use std::collections::BTreeMap;
use std::sync::Arc;

use kodecs_h264_harness::{Decoder as _, Picture as Frame};
use kodecs_h265::decode::{
	CodingTreeUnit, CodingUnit, Coefficient, Mode, Partition, Picture, SliceData, TransformUnit,
};
use kodecs_h265::{Parser, Pps, ScalingLists, Sps, Unit, Units};

use crate::ffmpeg::Ffmpeg;

/// The byte budget: larger than any NAL unit of a test stream.
const MAX_BYTES: usize = 1 << 26;

/// What a stream's comparison covered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Compared {
	/// Pictures parsed.
	pub pictures: usize,
	/// Pictures FFmpeg output, whose intra blocks were compared.
	pub compared: usize,
	/// Intra transform blocks predicted, of any component.
	pub blocks: usize,
	/// Those with a residual.
	pub residuals: usize,
	/// Those that skip the transform.
	pub skipped: usize,
	/// Those of units that bypass quantization.
	pub bypassed: usize,
	/// PCM coding units.
	pub pcm: usize,
	/// Blocks with a residual scaled by lists.
	pub scaled: usize,
	/// Inter coding units, which are parsed only.
	pub inter: usize,
}

impl std::ops::AddAssign for Compared {
	fn add_assign(&mut self, other: Self) {
		self.pictures += other.pictures;
		self.compared += other.compared;
		self.blocks += other.blocks;
		self.residuals += other.residuals;
		self.skipped += other.skipped;
		self.bypassed += other.bypassed;
		self.pcm += other.pcm;
		self.scaled += other.scaled;
		self.inter += other.inter;
	}
}

/// Parses `stream` with kodecs-h265 and decodes it with FFmpeg, comparing each intra coding unit
/// of the pictures FFmpeg outputs.
///
/// # Errors
///
/// It describes the first difference, or what either fails on.
pub fn compare(stream: &[u8]) -> Result<Compared, String> {
	let mut ffmpeg = Ffmpeg::h265_unfiltered().map_err(|err| err.to_string())?;
	let mut compared = Compared::default();
	let mut parsed = BTreeMap::new();
	let mut parser = Parser::new(MAX_BYTES);
	for (id, access_unit) in access_units(stream)?.iter().enumerate() {
		let picture = parse(&mut parser, access_unit).map_err(|err| format!("access unit {id}: {err}"))?;
		if let Some(picture) = picture {
			compared.pictures += 1;
			parsed.insert(id as u64, picture);
		}
		ffmpeg
			.send(&sets_in_order(access_unit)?, id as u64)
			.map_err(|err| format!("access unit {id}: {err}"))?;
		receive(&mut ffmpeg, &mut parsed, &mut compared)?;
	}
	ffmpeg.flush().map_err(|err| err.to_string())?;
	receive(&mut ffmpeg, &mut parsed, &mut compared)?;
	Ok(compared)
}

fn receive(ffmpeg: &mut Ffmpeg, parsed: &mut BTreeMap<u64, Parsed>, compared: &mut Compared) -> Result<(), String> {
	while let Some(frame) = ffmpeg.receive().map_err(|err| err.to_string())? {
		let id = frame.id;
		let picture = parsed
			.remove(&id)
			.ok_or_else(|| format!("FFmpeg output picture {id}, which isn't parsed"))?;
		picture
			.compare(&frame, compared)
			.map_err(|err| format!("picture {id}: {err}"))?;
		compared.compared += 1;
	}
	Ok(())
}

/// Splits an Annex B stream where each picture starts (7.4.2.4.4), keeping only the base layer.
fn access_units(stream: &[u8]) -> Result<Vec<Vec<u8>>, String> {
	let mut units = Units::new(stream);
	let mut all = vec![Vec::new()];
	let mut has_picture = false;
	while let Some(nalu) = units.next(MAX_BYTES).map_err(|err| err.to_string())? {
		if nalu.layer() != 0 {
			continue;
		}
		let first = nalu.is_slice() && nalu.payload().first().is_some_and(|byte| byte & 0x80 != 0);
		// Parameter sets, delimiters, prefix SEI and reserved kinds that precede a picture.
		let leads = matches!(nalu.kind(), 32..=35 | 39 | 41..=44 | 48..=55);
		if has_picture && (first || leads) {
			all.push(Vec::new());
			has_picture = false;
		}
		has_picture |= first;
		let last = all.last_mut().expect("there is always one");
		last.extend([0, 0, 0, 1]);
		last.extend(nalu.data());
	}
	Ok(all)
}

/// An access unit with its VPSs, SPSs and PPSs first, in that order. FFmpeg refuses a PPS before its
/// SPS, which the specification allows as long as both come before a slice activates them (7.4.2.4.2).
fn sets_in_order(access_unit: &[u8]) -> Result<Vec<u8>, String> {
	let mut units = Units::new(access_unit);
	let mut all = Vec::new();
	while let Some(nalu) = units.next(MAX_BYTES).map_err(|err| err.to_string())? {
		all.push(nalu);
	}
	// Stable, so of several with one id the last still wins.
	all.sort_by_key(|nalu| match nalu.kind() {
		// The access unit delimiter stays in front.
		35 => 0,
		kind @ 32..=34 => kind,
		_ => u8::MAX,
	});
	Ok(all
		.iter()
		.flat_map(|nalu| [&[0, 0, 0, 1], nalu.data()].concat())
		.collect())
}

/// A coding tree unit as kodecs-h265 read it.
struct Tree {
	x: usize,
	y: usize,
	/// The last independent slice segment, which is what `SliceAddrRs` tells apart.
	slice: usize,
	/// `slice_cb_qp_offset` and `slice_cr_qp_offset`.
	qp_offsets: [i32; 2],
	coding_units: Vec<CodingUnit>,
	transform_units: Vec<TransformUnit>,
	levels: Vec<Coefficient>,
	samples: Vec<u8>,
}

/// A picture as kodecs-h265 read it.
struct Parsed {
	sps: Arc<Sps>,
	pps: Arc<Pps>,
	trees: Vec<Tree>,
}

/// Parses an access unit, which holds at most one picture.
fn parse(parser: &mut Parser, access_unit: &[u8]) -> Result<Option<Parsed>, String> {
	let mut rest = access_unit;
	let mut current: Option<(Picture, Parsed)> = None;
	let mut unit = CodingTreeUnit::new().map_err(|err| err.to_string())?;
	let (mut slice, mut qp_offsets) = (0, [0; 2]);
	loop {
		let (nalu, header, sps, pps) = match parser.next(&mut rest) {
			Ok(None) => break,
			Ok(Some(Unit::Slice { nalu, header, sps, pps })) => (nalu, header, sps, pps),
			Ok(Some(_)) => continue,
			Err(err) => return Err(err.to_string()),
		};
		if header.first_slice_segment_in_pic_flag {
			let picture = Picture::new(&sps, &pps).map_err(|err| err.to_string())?;
			let trees = Vec::new();
			current = Some((picture, Parsed { sps, pps, trees }));
		}
		let (picture, parsed) = current.as_mut().ok_or("a picture without its first slice segment")?;
		if !header.dependent_slice_segment_flag {
			slice += 1;
			qp_offsets = [header.cb_qp_offset, header.cr_qp_offset].map(i32::from);
		}
		let data = SliceData::new(&nalu, &header).map_err(|err| err.to_string())?;
		let mut segment = picture.segment(&data).map_err(|err| err.to_string())?;
		let size = parsed.sps.ctb_size_y as usize;
		while segment
			.read(&mut unit)
			.map_err(|err| format!("unit {} of the picture: {err}", parsed.trees.len()))?
		{
			parsed.trees.push(Tree {
				x: unit.column() as usize * size,
				y: unit.row() as usize * size,
				slice,
				qp_offsets,
				coding_units: unit.coding_units().collect(),
				transform_units: unit.transform_units().collect(),
				levels: unit.levels().collect(),
				samples: unit.samples().to_vec(),
			});
		}
	}
	let Some((picture, parsed)) = current else {
		return Ok(None);
	};
	if !picture.is_complete() {
		return Err("the picture misses coding tree units".into());
	}
	Ok(Some(parsed))
}

/// What availability (6.4.1) asks of each 4x4 block of luma.
#[derive(Clone, Copy)]
struct Block {
	/// Its place in decoding order.
	order: usize,
	slice: usize,
	/// The column and the row of its tile.
	tile: (usize, usize),
	intra: bool,
}

struct Reconstruction<'a> {
	frame: &'a Frame<'a>,
	lists: Option<ScalingLists>,
	constrained: bool,
	strong: bool,
	stride: usize,
	blocks: Vec<Block>,
}

impl Parsed {
	fn compare(&self, frame: &Frame<'_>, compared: &mut Compared) -> Result<(), String> {
		let (sps, pps) = (&*self.sps, &*self.pps);
		let (width, height) = (
			usize::from(sps.pic_width_in_luma_samples),
			usize::from(sps.pic_height_in_luma_samples),
		);
		if (frame.width, frame.height) != (width, height) {
			return Err(format!(
				"FFmpeg's is {}x{}, not {width}x{height}",
				frame.width, frame.height
			));
		}
		let stride = width.div_ceil(4);
		let none = Block {
			order: usize::MAX,
			slice: 0,
			tile: (0, 0),
			intra: false,
		};
		let mut blocks = vec![none; stride * height.div_ceil(4)];
		let starts = self.tile_starts();
		for (index, tree) in self.trees.iter().enumerate() {
			let position = |starts: &[usize], at: usize| starts.iter().filter(|&&start| start <= at).count();
			let tile = (position(&starts[0], tree.x), position(&starts[1], tree.y));
			for unit in &tree.coding_units {
				let size = 1_usize << unit.log2_size;
				for y in (0..size).step_by(4) {
					for x in (0..size).step_by(4) {
						let (x, y) = (usize::from(unit.x) + x, usize::from(unit.y) + y);
						blocks[(tree.y + y) / 4 * stride + (tree.x + x) / 4] = Block {
							order: index << 8 | z_order(x / 4, y / 4),
							slice: tree.slice,
							tile,
							intra: matches!(unit.mode, Mode::Intra | Mode::Pcm),
						};
					}
				}
			}
		}
		if blocks.iter().any(|block| block.order == usize::MAX) {
			return Err("the coding units don't cover the picture".into());
		}
		let it = Reconstruction {
			frame,
			lists: pps.scaling_lists(sps),
			constrained: pps.constrained_intra_pred_flag,
			strong: sps.strong_intra_smoothing_enabled_flag,
			stride,
			blocks,
		};
		for tree in &self.trees {
			let mut ends = tree
				.coding_units
				.iter()
				.skip(1)
				.map(|unit| usize::from(unit.transform_units));
			for unit in &tree.coding_units {
				let transform_units =
					usize::from(unit.transform_units)..ends.next().unwrap_or(tree.transform_units.len());
				match unit.mode {
					Mode::Inter | Mode::Skip => compared.inter += 1,
					Mode::Pcm => it.pcm(tree, unit, compared)?,
					Mode::Intra => {
						for transform_unit in &tree.transform_units[transform_units] {
							it.transform_unit(
								tree,
								unit,
								transform_unit,
								[pps.cb_qp_offset, pps.cr_qp_offset].map(i32::from),
								compared,
							)?;
						}
					}
				}
			}
		}
		Ok(())
	}

	/// Where each column and each row of tiles starts, in luma samples (6.5.1).
	fn tile_starts(&self) -> [Vec<usize>; 2] {
		let (sps, size) = (&*self.sps, self.sps.ctb_size_y as usize);
		let Some(tiles) = &self.pps.tiles else {
			return [vec![0], vec![0]];
		};
		let starts = |count_minus1: u8, sizes_minus1: &[u32], units: u32| -> Vec<usize> {
			let count = usize::from(count_minus1) + 1;
			(0..count)
				.map(|index| {
					let units = if tiles.uniform_spacing_flag {
						index * units as usize / count
					} else {
						sizes_minus1[..index].iter().map(|&size| size as usize + 1).sum()
					};
					units * size
				})
				.collect()
		};
		[
			starts(
				tiles.columns_minus1,
				&tiles.column_width_minus1,
				sps.pic_width_in_ctbs_y,
			),
			starts(tiles.rows_minus1, &tiles.row_height_minus1, sps.pic_height_in_ctbs_y),
		]
	}
}

/// The place of a 4x4 block among those of its coding tree block (6.5.2).
fn z_order(x: usize, y: usize) -> usize {
	(0..4)
		.map(|bit| (x >> bit & 1) << (2 * bit) | (y >> bit & 1) << (2 * bit + 1))
		.sum()
}

/// A transform block, in samples of its component.
#[derive(Clone, Copy)]
struct Target {
	component: usize,
	x: usize,
	y: usize,
	size: usize,
	/// `predModeIntra`.
	mode: u8,
}

impl Reconstruction<'_> {
	fn pcm(&self, tree: &Tree, unit: &CodingUnit, compared: &mut Compared) -> Result<(), String> {
		compared.pcm += 1;
		let mut samples = tree.samples[usize::from(unit.samples)..]
			.iter()
			.map(|&it| i32::from(it));
		for component in 0..3 {
			let shift = usize::from(component != 0);
			let target = Target {
				component,
				x: (tree.x + usize::from(unit.x)) >> shift,
				y: (tree.y + usize::from(unit.y)) >> shift,
				size: (1 << unit.log2_size) >> shift,
				mode: 0,
			};
			let block: Vec<i32> = samples.by_ref().take(target.size * target.size).collect();
			self.check(&target, &block, "PCM")?;
		}
		Ok(())
	}

	fn transform_unit(
		&self,
		tree: &Tree,
		unit: &CodingUnit,
		transform_unit: &TransformUnit,
		pps_offsets: [i32; 2],
		compared: &mut Compared,
	) -> Result<(), String> {
		let (x, y) = (usize::from(transform_unit.x), usize::from(transform_unit.y));
		let size = 1_usize << transform_unit.log2_size;
		let mut start = usize::from(transform_unit.levels);
		for component in 0..3 {
			if component > 0 && !transform_unit.chroma {
				break;
			}
			let levels = &tree.levels[start..][..usize::from(transform_unit.counts[component])];
			start += levels.len();
			let target = if component == 0 {
				let half = (1 << unit.log2_size) / 2;
				let quarter =
					usize::from(x >= usize::from(unit.x) + half) + 2 * usize::from(y >= usize::from(unit.y) + half);
				if unit.partition != Partition::Quarters && unit.luma_modes != [unit.luma_modes[0]; 4] {
					return Err("an undivided coding unit has several modes".into());
				}
				Target {
					component,
					x: tree.x + x,
					y: tree.y + y,
					size,
					mode: unit.luma_modes[quarter],
				}
			} else {
				// The last of 4 units with 4x4 luma holds the chroma of all, from the first's position.
				Target {
					component,
					x: (tree.x + (x & !7)) / 2,
					y: (tree.y + (y & !7)) / 2,
					size: (size / 2).max(4),
					mode: unit.chroma_mode,
				}
			};
			let mut block = self.predict(&target);
			let skip = transform_unit.skip[component];
			compared.blocks += 1;
			compared.residuals += usize::from(!levels.is_empty());
			compared.skipped += usize::from(skip);
			compared.bypassed += usize::from(unit.bypass);
			compared.scaled += usize::from(self.lists.is_some() && !unit.bypass && !levels.is_empty());
			if !levels.is_empty() {
				let qp = match component {
					0 => i32::from(unit.qp),
					_ => chroma_qp(i32::from(unit.qp) + pps_offsets[component - 1] + tree.qp_offsets[component - 1]),
				};
				let residual = self.residual(&target, levels, qp, skip, unit.bypass);
				for (sample, residual) in block.iter_mut().zip(residual) {
					*sample = (*sample + residual).clamp(0, 255);
				}
			}
			let what = format!("unit {unit:?}, {transform_unit:?}, mode {}", target.mode);
			self.check(&target, &block, &what)?;
		}
		Ok(())
	}

	fn sample(&self, component: usize, x: usize, y: usize) -> i32 {
		let plane = &self.frame.planes[component];
		plane.data[y * plane.stride + x].into()
	}

	fn check(&self, target: &Target, block: &[i32], what: &str) -> Result<(), String> {
		for (index, &sample) in block.iter().enumerate() {
			let (x, y) = (target.x + index % target.size, target.y + index / target.size);
			let theirs = self.sample(target.component, x, y);
			if sample != theirs {
				return Err(format!(
					"component {} differs at {x}, {y}, in the block of {} from {}, {}: {sample}, but FFmpeg has {theirs} ({what})",
					target.component, target.size, target.x, target.y
				));
			}
		}
		Ok(())
	}

	/// The neighbouring sample at an offset from the block, if intra prediction may read it.
	fn neighbour(&self, target: &Target, dx: isize, dy: isize) -> Option<i32> {
		let shift = usize::from(target.component != 0);
		let (x, y) = (target.x.checked_add_signed(dx)?, target.y.checked_add_signed(dy)?);
		if x << shift >= self.frame.width || y << shift >= self.frame.height {
			return None;
		}
		let block = |x: usize, y: usize| self.blocks[(y << shift) / 4 * self.stride + (x << shift) / 4];
		let (current, other) = (block(target.x, target.y), block(x, y));
		let available = other.order <= current.order
			&& (other.slice, other.tile) == (current.slice, current.tile)
			&& (other.intra || !self.constrained);
		available.then(|| self.sample(target.component, x, y))
	}

	/// Predicts a block (8.4.4.2).
	fn predict(&self, target: &Target) -> Vec<i32> {
		let (n, mode, luma) = (target.size, target.mode, target.component == 0);
		// All neighbours in one line, from the bottom of the left column to the right of the row above, with
		// the corner at 2n.
		let line: Vec<Option<i32>> = (0..=4 * n as isize)
			.map(|at| {
				let at = at - 2 * n as isize;
				if at < 0 {
					self.neighbour(target, -1, -at - 1)
				} else {
					self.neighbour(target, at - 1, -1)
				}
			})
			.collect();
		// Each that is missing takes the one before it, and those before the first take that (8.4.4.2.2).
		let mut last = line.iter().copied().find_map(|it| it).unwrap_or(128);
		let mut p: Vec<i32> = line
			.into_iter()
			.map(|it| {
				last = it.unwrap_or(last);
				last
			})
			.collect();
		let corner = 2 * n;
		let distance = i32::from(mode).abs_diff(26).min(i32::from(mode).abs_diff(10));
		let threshold = match n {
			8 => 7,
			16 => 1,
			_ => 0,
		};
		// 8.4.4.2.3. Planar is far from both.
		if luma && mode != 1 && n != 4 && distance > threshold {
			let flat = |end: usize, middle: usize| (p[corner] + p[end] - 2 * p[middle]).abs() < 8;
			p = if self.strong && n == 32 && flat(4 * n, 3 * n) && flat(0, n) {
				(0..=4 * n)
					.map(|at| {
						let (end, away) = if at < corner {
							(0, corner - at)
						} else {
							(4 * n, at - corner)
						};
						let away = away as i32;
						((64 - away) * p[corner] + away * p[end] + 32) >> 6
					})
					.collect()
			} else {
				(0..=4 * n)
					.map(|at| {
						if at == 0 || at == 4 * n {
							p[at]
						} else {
							(p[at - 1] + 2 * p[at] + p[at + 1] + 2) >> 2
						}
					})
					.collect()
			};
		}
		let left = |y: usize| p[corner - 1 - y];
		let above = |x: usize| p[corner + 1 + x];
		let mut out = vec![0; n * n];
		let log2 = n.trailing_zeros();
		match mode {
			0 => {
				for (index, out) in out.iter_mut().enumerate() {
					let (x, y) = (index % n, index / n);
					let sum = (n - 1 - x) as i32 * left(y)
						+ (x + 1) as i32 * above(n)
						+ (n - 1 - y) as i32 * above(x)
						+ (y + 1) as i32 * left(n);
					*out = (sum + n as i32) >> (log2 + 1);
				}
			}
			1 => {
				let sum: i32 = (0..n).map(|at| left(at) + above(at)).sum();
				let dc = (sum + n as i32) >> (log2 + 1);
				out.fill(dc);
				if luma && n < 32 {
					for at in 1..n {
						out[at] = (above(at) + 3 * dc + 2) >> 2;
						out[at * n] = (left(at) + 3 * dc + 2) >> 2;
					}
					out[0] = (left(0) + 2 * dc + above(0) + 2) >> 2;
				}
			}
			_ => {
				// The horizontal modes are the vertical ones with the axes swapped.
				let vertical = mode >= 18;
				let away = if vertical {
					i32::from(mode) - 26
				} else {
					10 - i32::from(mode)
				};
				let angle = away.signum() * [0, 2, 5, 9, 13, 17, 21, 26, 32][away.unsigned_abs() as usize];
				let (main, side): (&dyn Fn(usize) -> i32, &dyn Fn(usize) -> i32) =
					if vertical { (&above, &left) } else { (&left, &above) };
				let reference = |at: i32| -> i32 {
					match at {
						0 => p[corner],
						1.. => main(at as usize - 1),
						// 8-54 and 8-62, by table 8-6.
						_ => {
							let inverse = match angle {
								-2 => -4096,
								-5 => -1638,
								-9 => -910,
								-13 => -630,
								-17 => -482,
								-21 => -390,
								-26 => -315,
								_ => -256,
							};
							side((((at * inverse + 128) >> 8) - 1) as usize)
						}
					}
				};
				for along in 0..n {
					let position = (along as i32 + 1) * angle;
					let (whole, part) = (position >> 5, position & 31);
					for across in 0..n {
						let at = across as i32 + whole + 1;
						let mut sample = reference(at);
						if part != 0 {
							sample = ((32 - part) * sample + part * reference(at + 1) + 16) >> 5;
						}
						if angle == 0 && luma && n < 32 && across == 0 {
							sample = (main(0) + ((side(along) - p[corner]) >> 1)).clamp(0, 255);
						}
						out[if vertical {
							along * n + across
						} else {
							across * n + along
						}] = sample;
					}
				}
			}
		}
		out
	}

	/// The residual of an intra block's levels (8.6.2).
	fn residual(&self, target: &Target, levels: &[Coefficient], qp: i32, skip: bool, bypass: bool) -> Vec<i32> {
		let n = target.size;
		let log2 = n.trailing_zeros();
		let mut d = vec![0; n * n];
		for level in levels {
			let (x, y) = (usize::from(level.at & 31), usize::from(level.at >> 5));
			d[y * n + x] = level.value.into();
		}
		if bypass {
			return d;
		}
		let shift = log2 + 3;
		let scale = [40_i64, 45, 51, 57, 64, 72][qp as usize % 6] << (qp / 6);
		for (index, d) in d.iter_mut().enumerate().filter(|(_, d)| **d != 0) {
			let factor = match &self.lists {
				Some(lists) if !(skip && n > 4) => scaling_factor(lists, target, index % n, index / n),
				_ => 16,
			};
			let scaled = (i64::from(*d) * factor * scale + (1 << (shift - 1))) >> shift;
			*d = scaled.clamp(-32768, 32767) as i32;
		}
		if skip {
			for d in &mut d {
				*d <<= 7;
			}
		} else {
			let sine = target.component == 0 && n == 4;
			let columns: Vec<i32> = (0..n * n)
				.map(|index| {
					let (x, y) = (index % n, index / n);
					let sum: i32 = (0..n).map(|at| basis(n, sine, at, y) * d[at * n + x]).sum();
					((sum + 64) >> 7).clamp(-32768, 32767)
				})
				.collect();
			d = (0..n * n)
				.map(|index| {
					let (x, y) = (index % n, index / n);
					(0..n).map(|at| basis(n, sine, at, x) * columns[y * n + at]).sum()
				})
				.collect();
		}
		d.iter().map(|&it| (it + (1 << 11)) >> 12).collect()
	}
}

/// `transMatrix` (8.6.4.2) of a frequency at a sample.
fn basis(n: usize, sine: bool, frequency: usize, at: usize) -> i32 {
	if sine {
		return [
			[29, 55, 74, 84],
			[74, 74, 0, -74],
			[84, -29, -74, 55],
			[55, -84, 74, -29],
		][frequency][at];
	}
	/// The cosines of a quarter turn in 32 steps, as the first column of the matrix rounds them.
	const COSINES: [i32; 33] = [
		64, 90, 90, 90, 89, 88, 87, 85, 83, 82, 80, 78, 75, 73, 70, 67, 64, 61, 57, 54, 50, 46, 43, 38, 36, 31, 25, 22,
		18, 13, 9, 4, 0,
	];
	let angle = (2 * at + 1) * frequency * (32 / n) % 128;
	let angle = if angle > 64 { 128 - angle } else { angle };
	if angle > 32 {
		-COSINES[64 - angle]
	} else {
		COSINES[angle]
	}
}

/// `ScalingFactor` of an intra block (7.4.5).
fn scaling_factor(lists: &ScalingLists, target: &Target, x: usize, y: usize) -> i64 {
	let matrix = target.component;
	let (list, dc, ratio): (&[u8], _, _) = match target.size {
		4 => (&lists.scaling_list_4x4[matrix], None, 1),
		8 => (&lists.scaling_list_8x8[matrix], None, 1),
		16 => (
			&lists.scaling_list_16x16[matrix],
			Some(lists.scaling_list_dc_coef_minus8_16x16[matrix]),
			2,
		),
		_ => (
			&lists.scaling_list_32x32[matrix],
			Some(lists.scaling_list_dc_coef_minus8_32x32[matrix]),
			4,
		),
	};
	if let (0, 0, Some(dc)) = (x, y, dc) {
		return i64::from(dc) + 8;
	}
	let (x, y, n) = (x / ratio, y / ratio, target.size / ratio);
	// The place in the up-right diagonal scan (6.5.3): after all shorter diagonals, from the bottom left.
	let place = (0..n * n)
		.filter(|at| {
			let (other_x, other_y) = (at % n, at / n);
			(other_x + other_y, other_x) < (x + y, x)
		})
		.count();
	list[place].into()
}

/// `QpC` of 4:2:0 (table 8-10), with `qPi` clipped as 8-285 does.
fn chroma_qp(index: i32) -> i32 {
	match index.clamp(0, 57) {
		index @ ..30 => index,
		index @ 30..=43 => [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37][index as usize - 30],
		index => index - 6,
	}
}
