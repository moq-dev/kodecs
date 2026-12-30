//! kodecs-h265's coding tree units against FFmpeg's samples.
//!
//! kodecs-h265 doesn't predict from other pictures yet, and FFmpeg doesn't export what it parses, so
//! the two meet at the samples of intra coding units, twice:
//!
//! - Each of their blocks is predicted from FFmpeg's own samples around it (8.4.4.2) with the residual
//!   of the levels kodecs-h265 read (8.6), and compared with FFmpeg's block. A wrong mode, split, level,
//!   QP, transform skip, bypass or PCM sample shows in the block that has it, and nowhere else. The
//!   kernels are kodecs-h265's, and which neighbours are available is worked out here.
//! - A picture with only intra units is also decoded by kodecs-h265 alone, and compared whole.
//!
//! FFmpeg leaves out the in-loop filters, whose output intra prediction never reads.
//!
//! It says nothing of what inter coding units predict from, of their residual, or of sample
//! adaptive offsets, where a wrong value only shows if it desynchronizes the arithmetic decoder and
//! fails the slice. kodecs-h265's own tests write those with an encoder and read them back.

use std::collections::BTreeMap;
use std::sync::Arc;

use kodecs_h264_harness::{Decoder as _, Picture as Frame};
use kodecs_h265::decode::{
	CodingTreeUnit, CodingUnit, Coefficient, Factors, Kind, LINE, Mode, Partition, Picture, Reconstruction, Residual,
	SliceData, TransformUnit, chroma_qp, predict,
};
use kodecs_h265::{Parser, Pps, Sps, Unit, Units};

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
	/// Those of them with only intra units, which were also decoded and compared whole.
	pub whole: usize,
	/// Of the blocks and units below, those in whole pictures that skip the transform, are PCM, or are scaled by lists.
	pub whole_skipped: usize,
	/// See [`Self::whole_skipped`].
	pub whole_pcm: usize,
	/// See [`Self::whole_skipped`].
	pub whole_scaled: usize,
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
		self.whole += other.whole;
		self.whole_skipped += other.whole_skipped;
		self.whole_pcm += other.whole_pcm;
		self.whole_scaled += other.whole_scaled;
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
pub(crate) fn access_units(stream: &[u8]) -> Result<Vec<Vec<u8>>, String> {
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
pub(crate) fn sets_in_order(access_unit: &[u8]) -> Result<Vec<u8>, String> {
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
	/// Its samples, unless it has inter units.
	samples: Option<Reconstruction>,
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
			let samples = Some(Reconstruction::new(&sps, &pps).map_err(|err| err.to_string())?);
			current = Some((
				picture,
				Parsed {
					sps,
					pps,
					trees,
					samples,
				},
			));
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
			if unit
				.coding_units()
				.any(|it| matches!(it.mode, Mode::Inter | Mode::Skip))
			{
				parsed.samples = None;
			}
			if let Some(samples) = &mut parsed.samples {
				samples
					.unit(&unit)
					.map_err(|err| format!("samples of unit {} of the picture: {err}", parsed.trees.len()))?;
			}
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

struct Blocks<'a> {
	frame: &'a Frame<'a>,
	factors: Option<Factors>,
	residual: Residual,
	constrained: bool,
	strong: bool,
	stride: usize,
	blocks: Vec<Block>,
}

impl Parsed {
	fn compare(&self, frame: &Frame<'_>, compared: &mut Compared) -> Result<(), String> {
		let before = *compared;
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
		let mut it = Blocks {
			frame,
			factors: pps.scaling_lists(sps).as_ref().map(Factors::new),
			residual: Residual::new(),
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
		if let Some(samples) = &self.samples {
			compared.whole += 1;
			compared.whole_skipped += compared.skipped - before.skipped;
			compared.whole_pcm += compared.pcm - before.pcm;
			compared.whole_scaled += compared.scaled - before.scaled;
			for (component, theirs) in frame.planes.iter().enumerate() {
				let (data, stride) = samples.plane(component as u8);
				let shift = usize::from(component != 0);
				let (width, height) = (width >> shift, height >> shift);
				let rows = data.chunks(stride).zip(theirs.data.chunks(theirs.stride));
				for (y, (ours, theirs)) in rows.take(height).enumerate() {
					if let Some(x) = (0..width).find(|&x| ours[x] != theirs[x]) {
						return Err(format!(
							"component {component} of the whole picture differs at {x}, {y}: {}, but FFmpeg has {}",
							ours[x], theirs[x]
						));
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

impl Blocks<'_> {
	fn pcm(&self, tree: &Tree, unit: &CodingUnit, compared: &mut Compared) -> Result<(), String> {
		compared.pcm += 1;
		let mut samples = tree.samples[usize::from(unit.samples)..].iter().copied();
		for component in 0..3 {
			let shift = usize::from(component != 0);
			let target = Target {
				component,
				x: (tree.x + usize::from(unit.x)) >> shift,
				y: (tree.y + usize::from(unit.y)) >> shift,
				size: (1 << unit.log2_size) >> shift,
				mode: 0,
			};
			let block: Vec<u8> = samples.by_ref().take(target.size * target.size).collect();
			self.check(&target, &block, "PCM")?;
		}
		Ok(())
	}

	fn transform_unit(
		&mut self,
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
			let mut block = self.predict(&target)?;
			let skip = transform_unit.skip[component];
			compared.blocks += 1;
			compared.residuals += usize::from(!levels.is_empty());
			compared.skipped += usize::from(skip);
			compared.bypassed += usize::from(unit.bypass);
			compared.scaled += usize::from(self.factors.is_some() && !unit.bypass && !levels.is_empty());
			if !levels.is_empty() {
				let qp = match component {
					0 => unit.qp as u8,
					_ => chroma_qp(i32::from(unit.qp) + pps_offsets[component - 1] + tree.qp_offsets[component - 1]),
				};
				let kind = if unit.bypass {
					Kind::Bypass
				} else if skip {
					Kind::Skip
				} else if component == 0 && target.size == 4 {
					Kind::Sine
				} else {
					Kind::Cosine
				};
				self.add_residual(&target, &mut block, levels, qp, kind)?;
			}
			let what = format!("unit {unit:?}, {transform_unit:?}, mode {}", target.mode);
			self.check(&target, &block, &what)?;
		}
		Ok(())
	}

	fn sample(&self, component: usize, x: usize, y: usize) -> u8 {
		let plane = &self.frame.planes[component];
		plane.data[y * plane.stride + x]
	}

	fn check(&self, target: &Target, block: &[u8], what: &str) -> Result<(), String> {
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
	fn neighbour(&self, target: &Target, dx: isize, dy: isize) -> Option<u8> {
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
	fn predict(&self, target: &Target) -> Result<Vec<u8>, String> {
		let n = target.size;
		let (mut line, mut available) = ([0; LINE], 0);
		// From the bottom of the left column to the right of the row above, with the corner at 2n.
		for (at, slot) in line.iter_mut().enumerate().take(4 * n + 1) {
			let away = at as isize - 2 * n as isize;
			let neighbour = if away < 0 {
				self.neighbour(target, -1, -away - 1)
			} else {
				self.neighbour(target, away - 1, -1)
			};
			let unit = if at <= 2 * n { at / 4 } else { at.div_ceil(4) };
			if let Some(sample) = neighbour {
				*slot = sample;
				available |= 1 << unit;
			} else if available >> unit & 1 != 0 {
				return Err("only some of 4 neighbours are available".into());
			}
		}
		let mut out = vec![0; n * n];
		let luma = target.component == 0;
		if !predict(
			&mut out,
			n,
			&line,
			available,
			n.trailing_zeros(),
			target.mode,
			luma,
			self.strong,
		) {
			return Err(format!("kodecs-h265 refuses mode {} of {n}", target.mode));
		}
		Ok(out)
	}

	/// Adds the residual of an intra block's levels (8.6.2).
	fn add_residual(
		&mut self,
		target: &Target,
		block: &mut [u8],
		levels: &[Coefficient],
		qp: u8,
		kind: Kind,
	) -> Result<(), String> {
		let log2_size = target.size.trailing_zeros();
		self.residual.start(log2_size);
		for &level in levels {
			if kind == Kind::Bypass {
				self.residual.set(level.at, level.value);
				continue;
			}
			let factor = match &self.factors {
				Some(factors) => factors.at(log2_size, target.component, level.at),
				None => 16,
			};
			self.residual.scale(level, factor, qp);
		}
		self.residual.invert(kind);
		if !self.residual.add(block, target.size) {
			return Err(format!("kodecs-h265 refuses a residual of {}", target.size));
		}
		Ok(())
	}
}
