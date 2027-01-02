use super::*;
use crate::dpb::{Entry, Reference};
use crate::tests::{FIXTURES, MAX_BYTES, fixture};
use crate::{Parser, PpsBuilder, SliceHeaderBuilder, SliceType, SpsBuilder, Tools, Unit, Units, VpsBuilder};
use encoder::{Context, Encoder};
use std::sync::Arc;

mod encoder;

/// The context variables of what inter slices say outside of residuals (tables 9-5 to 9-37).
#[derive(Clone, Copy)]
struct Contexts {
	sao_merge: Context,
	sao_type: Context,
	split: [Context; 3],
	skip: [Context; 3],
	pred_mode: Context,
	part_mode: [Context; 4],
	root: Context,
	merge: Context,
	merge_index: Context,
	inter_pred: [Context; 5],
	reference: [Context; 2],
	predictor: Context,
	mvd: [Context; 2],
}

impl Contexts {
	/// Those of `initType` 1 or 2.
	fn new(init_type: usize, qp: i32) -> Self {
		let one = |values: [i32; 2]| Context::new(values[init_type - 1], qp);
		let same = |value| Context::new(value, qp);
		Self {
			sao_merge: same(153),
			sao_type: one([185, 160]),
			split: [107, 139, 126].map(same),
			skip: [197, 185, 201].map(same),
			pred_mode: one([149, 134]),
			part_mode: [154, 139, 154, 154].map(same),
			root: same(79),
			merge: one([110, 154]),
			merge_index: one([122, 137]),
			inter_pred: [95, 79, 63, 31, 31].map(same),
			reference: [153, 153].map(same),
			predictor: same(168),
			mvd: [one([140, 169]), same(198)],
		}
	}
}

/// SplitMix64.
struct Random(u64);

impl Random {
	fn next(&mut self) -> u64 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut it = self.0;
		it = (it ^ it >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		it = (it ^ it >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
		it ^ it >> 31
	}

	fn below(&mut self, end: u32) -> u32 {
		(self.next() % u64::from(end)) as u32
	}

	fn flag(&mut self) -> bool {
		self.below(2) != 0
	}
}

/// What a test unit has to give back.
#[derive(Debug, Default, PartialEq)]
struct Expected {
	sao: Option<Sao>,
	coding_units: Vec<CodingUnit>,
	prediction_units: Vec<PredictionUnit>,
}

/// Writes random coding tree units without residuals.
struct Writer {
	random: Random,
	encoder: Encoder,
	contexts: Contexts,
	tools: Tools,
	bi: bool,
	mvd_l1_zero: bool,
	merge_candidates: u32,
	references: [u32; 2],
	qp: i8,
	width: u32,
	height: u32,
	/// The depth of the coding unit at each 8x8 block that has one, and whether it is skipped.
	blocks: Vec<Option<(u32, bool)>>,
	unit: Expected,
}

impl Writer {
	fn block(&self, x: Option<u32>, y: Option<u32>) -> Option<(u32, bool)> {
		self.blocks[(y? / 8 * self.width.div_ceil(8) + x? / 8) as usize]
	}

	fn neighbours(&self, x: u32, y: u32) -> [Option<(u32, bool)>; 2] {
		[
			self.block(x.checked_sub(1), Some(y)),
			self.block(Some(x), y.checked_sub(1)),
		]
	}

	fn sao(&mut self, left: Option<Sao>, above: Option<Sao>) -> Sao {
		for other in [left, above].into_iter().flatten() {
			let merge = self.random.flag();
			self.encoder.bin(&mut self.contexts.sao_merge, merge);
			if merge {
				return other;
			}
		}
		let mut sao = Sao {
			kind: [0; 3],
			class: [0; 3],
			offsets: [[0; 4]; 3],
		};
		for component in 0..3 {
			if component == 2 {
				sao.kind[2] = sao.kind[1];
			} else {
				sao.kind[component] = self.random.below(3) as u8;
				self.encoder.bin(&mut self.contexts.sao_type, sao.kind[component] != 0);
				if sao.kind[component] != 0 {
					self.encoder.bypass(sao.kind[component] == 2);
				}
			}
			if sao.kind[component] == 0 {
				continue;
			}
			let sizes = [(); 4].map(|()| self.random.below(8));
			for size in sizes {
				self.encoder.unary(size, 7);
			}
			let mut signs = [false, false, true, true];
			if sao.kind[component] == 1 {
				for (sign, size) in signs.iter_mut().zip(sizes) {
					*sign = size != 0 && self.random.flag();
					if size != 0 {
						self.encoder.bypass(*sign);
					}
				}
				sao.class[component] = self.random.below(32) as u8;
				self.encoder.fixed(sao.class[component].into(), 5);
			} else if component == 2 {
				sao.class[2] = sao.class[1];
			} else {
				sao.class[component] = self.random.below(4) as u8;
				self.encoder.fixed(sao.class[component].into(), 2);
			}
			for (at, size) in sizes.into_iter().enumerate() {
				sao.offsets[component][at] = if signs[at] { -(size as i8) } else { size as i8 };
			}
		}
		sao
	}

	/// `at` is the corner of the coding tree block, and `x` and `y` are in the picture.
	fn quadtree(&mut self, at: (u32, u32), x: u32, y: u32, log2_size: u32, depth: u32) {
		if x >= self.width || y >= self.height {
			return;
		}
		let size = 1 << log2_size;
		let inside = x + size <= self.width && y + size <= self.height;
		let mut split = log2_size > self.tools.log2_min_cb;
		if split && inside {
			split = self.random.flag();
			let deeper = self
				.neighbours(x, y)
				.iter()
				.filter(|it| it.is_some_and(|(other, _)| other > depth))
				.count();
			self.encoder.bin(&mut self.contexts.split[deeper], split);
		}
		if !split {
			return self.coding_unit(at, x, y, log2_size, depth);
		}
		let half = size / 2;
		for (x, y) in [(x, y), (x + half, y), (x, y + half), (x + half, y + half)] {
			self.quadtree(at, x, y, log2_size - 1, depth + 1);
		}
	}

	fn coding_unit(&mut self, at: (u32, u32), x: u32, y: u32, log2_size: u32, depth: u32) {
		let size = 1 << log2_size;
		let first = self.unit.prediction_units.len();
		let skip = self.random.flag();
		let skipped = self
			.neighbours(x, y)
			.iter()
			.filter(|it| it.is_some_and(|(_, skip)| skip))
			.count();
		self.encoder.bin(&mut self.contexts.skip[skipped], skip);
		let mut partition = Partition::Whole;
		let (left, top) = (x - at.0, y - at.1);
		if skip {
			let motion = self.merge();
			self.prediction_unit(left, top, size, size, motion);
		} else {
			self.encoder.bin(&mut self.contexts.pred_mode, false);
			partition = self.partition(log2_size);
			let (half, quarter) = (size / 2, size / 4);
			let units = match partition {
				Partition::Whole => vec![(0, 0, size, size)],
				Partition::Rows => vec![(0, 0, size, half), (0, half, size, half)],
				Partition::Columns => vec![(0, 0, half, size), (half, 0, half, size)],
				Partition::Quarters => vec![
					(0, 0, half, half),
					(half, 0, half, half),
					(0, half, half, half),
					(half, half, half, half),
				],
				Partition::Up => vec![(0, 0, size, quarter), (0, quarter, size, 3 * quarter)],
				Partition::Down => vec![(0, 0, size, 3 * quarter), (0, 3 * quarter, size, quarter)],
				Partition::Left => vec![(0, 0, quarter, size), (quarter, 0, 3 * quarter, size)],
				Partition::Right => vec![(0, 0, 3 * quarter, size), (3 * quarter, 0, quarter, size)],
			};
			for (dx, dy, width, height) in units {
				// A whole unit that merges has a residual, or it would be skipped.
				let merge = partition != Partition::Whole && self.random.flag();
				self.encoder.bin(&mut self.contexts.merge, merge);
				let motion = if merge {
					self.merge()
				} else {
					self.motion(width + height == 12, depth)
				};
				self.prediction_unit(left + dx, top + dy, width, height, motion);
			}
			self.encoder.bin(&mut self.contexts.root, false);
		}
		for y in (y..y + size).step_by(8) {
			for x in (x..x + size).step_by(8) {
				self.blocks[(y / 8 * self.width.div_ceil(8) + x / 8) as usize] = Some((depth, skip));
			}
		}
		self.unit.coding_units.push(CodingUnit {
			x: left as u8,
			y: top as u8,
			log2_size: log2_size as u8,
			mode: if skip { Mode::Skip } else { Mode::Inter },
			partition,
			bypass: false,
			luma_modes: [1; 4],
			chroma_mode: 1,
			qp: self.qp,
			prediction_units: first as u16,
			transform_units: 0,
			samples: 0,
		});
	}

	fn prediction_unit(&mut self, x: u32, y: u32, width: u32, height: u32, motion: Motion) {
		self.unit.prediction_units.push(PredictionUnit {
			x: x as u8,
			y: y as u8,
			width: width as u8,
			height: height as u8,
			motion,
		});
	}

	/// Table 9-45.
	fn partition(&mut self, log2_size: u32) -> Partition {
		let smallest = log2_size == self.tools.log2_min_cb;
		let (partition, bins, bypass): (_, &[bool], _) = match self.random.below(8) {
			1 => (
				Partition::Rows,
				if smallest { &[false, true] } else { &[false, true, true] },
				None,
			),
			2 if !smallest => (Partition::Columns, &[false, false, true], None),
			2 if log2_size == 3 => (Partition::Columns, &[false, false], None),
			2 => (Partition::Columns, &[false, false, true], None),
			3 if smallest && log2_size > 3 => (Partition::Quarters, &[false, false, false], None),
			4 if !smallest => (Partition::Up, &[false, true, false], Some(false)),
			5 if !smallest => (Partition::Down, &[false, true, false], Some(true)),
			6 if !smallest => (Partition::Left, &[false, false, false], Some(false)),
			7 if !smallest => (Partition::Right, &[false, false, false], Some(true)),
			_ => (Partition::Whole, &[true], None),
		};
		for (at, &bin) in bins.iter().enumerate() {
			// The third bin has a context of its own where the unit is the smallest.
			let context = if at == 2 && !smallest { 3 } else { at };
			self.encoder.bin(&mut self.contexts.part_mode[context], bin);
		}
		if let Some(bin) = bypass {
			self.encoder.bypass(bin);
		}
		partition
	}

	fn merge(&mut self) -> Motion {
		let index = self.random.below(self.merge_candidates);
		if self.merge_candidates > 1 {
			self.encoder.bin(&mut self.contexts.merge_index, index != 0);
			if index != 0 {
				self.encoder.unary(index - 1, self.merge_candidates - 2);
			}
		}
		Motion::Merge(index as u8)
	}

	fn motion(&mut self, small: bool, depth: u32) -> Motion {
		let mut lists = [true, false];
		if self.bi {
			let both = !small && self.random.flag();
			if !small {
				self.encoder.bin(&mut self.contexts.inter_pred[depth as usize], both);
			}
			if both {
				lists = [true; 2];
			} else {
				let second = self.random.flag();
				self.encoder.bin(&mut self.contexts.inter_pred[4], second);
				lists = [!second, second];
			}
		}
		let first = lists[0].then(|| self.reference(0, false));
		let second = lists[1].then(|| self.reference(1, lists[0] && self.mvd_l1_zero));
		Motion::Explicit(first, second)
	}

	fn reference(&mut self, list: usize, still: bool) -> ListMotion {
		let count = self.references[list];
		let index = self.random.below(count);
		// Truncated rice, of which the first two bins have contexts.
		for bin in 0..index.saturating_add(1).min(count - 1) {
			match self.contexts.reference.get_mut(bin as usize) {
				Some(context) => self.encoder.bin(context, bin < index),
				None => self.encoder.bypass(bin < index),
			}
		}
		let mvd = if still { Mvd { x: 0, y: 0 } } else { self.mvd() };
		let predictor = self.random.flag();
		self.encoder.bin(&mut self.contexts.predictor, predictor);
		ListMotion {
			index: index as u8,
			predictor,
			mvd,
		}
	}

	fn mvd(&mut self) -> Mvd {
		let mvd = [(); 2].map(|()| match self.random.below(8) {
			0 => 0,
			1 => 1,
			2 => -1,
			3 => i16::MIN,
			4 => i16::MAX,
			5 => self.random.next() as i16,
			_ => self.random.next() as i16 >> 8,
		});
		for it in mvd {
			self.encoder.bin(&mut self.contexts.mvd[0], it != 0);
		}
		for it in mvd.into_iter().filter(|&it| it != 0) {
			self.encoder.bin(&mut self.contexts.mvd[1], it.unsigned_abs() > 1);
		}
		for it in mvd.into_iter().filter(|&it| it != 0) {
			if it.unsigned_abs() > 1 {
				self.encoder.exp_golomb(u32::from(it.unsigned_abs()) - 2, 1);
			}
			self.encoder.bypass(it < 0);
		}
		Mvd { x: mvd[0], y: mvd[1] }
	}
}

/// Adds emulation prevention to an Annex B unit.
fn escape(header: &[u8], data: &[u8]) -> Vec<u8> {
	let mut out = header.to_vec();
	let mut zeros = header.iter().rev().take_while(|&&byte| byte == 0).count();
	for &byte in data {
		if zeros >= 2 && byte <= 3 {
			out.push(3);
			zeros = 0;
		}
		out.push(byte);
		zeros = if byte == 0 { zeros + 1 } else { 0 };
	}
	out
}

/// The offsets, merges, references and vector differences that a random slice was written with come back. A wrong sign or order
/// of these leaves the arithmetic decoder in step, so a stream that parses says little of them.
fn inter_units(seed: u64, width: u32, height: u32) -> usize {
	let mut vectors = 0;
	let mut random = Random(seed);
	let bi = random.flag();
	let log2_min_cb = 3 + random.below(2);
	let tools = Tools {
		log2_min_cb,
		log2_ctb: 4 + random.below(3).max(log2_min_cb - 3),
		log2_min_tb: 2,
		log2_max_tb: 4,
		depth_inter: random.below(3),
		depth_intra: random.below(3),
		sao: true,
		amp: true,
		temporal_mvp: false,
		transform_skip: false,
		cu_qp_delta: true,
	};
	let mut parser = Parser::new(MAX_BYTES);
	let sets = [
		VpsBuilder::new(93).build(),
		SpsBuilder::new(93, tools)
			.resolution(width, height, width, height)
			.build(),
		PpsBuilder::new(tools).build(),
	];
	for set in sets {
		parser.parse(&set.unwrap().bytes()[4..]).unwrap();
	}
	let type_ = if bi { SliceType::B } else { SliceType::P };
	let written = SliceHeaderBuilder::new(1, type_, tools).count(1).build().unwrap();
	// The parser wants data after the header.
	let with_data = [&written.bytes()[4..], &[0xff, 0x80]].concat();
	let Unit::Slice {
		mut header, sps, pps, ..
	} = parser.parse(&with_data).unwrap()
	else {
		panic!("not a slice");
	};
	assert_eq!(header.type_, type_);
	// The decoder takes these from the header alone.
	// Its most is 15 (7.4.7.1).
	let references = [1 + random.below(15), 1 + random.below(15)];
	header.num_ref_idx_l0_active_minus1 = references[0] as u8 - 1;
	header.num_ref_idx_l1_active_minus1 = references[1] as u8 - 1;
	header.five_minus_max_num_merge_cand = random.below(5) as u8;
	header.mvd_l1_zero_flag = random.flag();
	header.cabac_init_flag = random.flag();
	let qp = 26 + pps.init_qp_minus26 + header.qp_delta;
	let init_type = if bi != header.cabac_init_flag { 2 } else { 1 };

	let mut writer = Writer {
		encoder: Encoder::new(),
		contexts: Contexts::new(init_type, qp.into()),
		tools,
		bi,
		mvd_l1_zero: header.mvd_l1_zero_flag,
		merge_candidates: 5 - u32::from(header.five_minus_max_num_merge_cand),
		references,
		qp,
		width,
		height,
		blocks: vec![None; (width.div_ceil(8) * height.div_ceil(8)) as usize],
		unit: Expected::default(),
		random,
	};
	let size = 1 << tools.log2_ctb;
	let (columns, rows) = (width.div_ceil(size), height.div_ceil(size));
	let mut expected: Vec<Expected> = Vec::new();
	for index in 0..columns * rows {
		let (column, row) = (index % columns, index / columns);
		let before = |back: u32| expected[(index - back) as usize].sao;
		let left = if column > 0 { before(1) } else { None };
		let above = if row > 0 { before(columns) } else { None };
		writer.unit.sao = Some(writer.sao(left, above));
		let at = (column * size, row * size);
		writer.quadtree(at, at.0, at.1, tools.log2_ctb, 0);
		writer.encoder.terminate(index + 1 == columns * rows);
		expected.push(std::mem::take(&mut writer.unit));
	}
	let nal = escape(&written.bytes()[4..], &writer.encoder.finish());

	let nalu = Nalu::new(&nal, MAX_BYTES).unwrap();
	let data = SliceData::new(&nalu, &header).unwrap();
	let mut picture = Picture::new(&sps, &pps).unwrap();
	// Whatever is predicted from a flat picture is as flat.
	let mut reference = Frame::new(&picture, 0).unwrap();
	for component in 0..3 {
		reference.plane_mut(component).fill(77);
	}
	reference.extend();
	let entry = Entry {
		slot: 0,
		handle: Arc::new(reference),
		poc: 0,
		reference: Reference::ShortTerm,
	};
	header.temporal_mvp_enabled_flag = true;
	header.collocated_ref_idx = 0;
	let lists = [references[0], if bi { references[1] } else { 0 }];
	let lists = lists.map(|count| vec![Some(entry.clone()); count as usize]);
	let references = References::new(&picture, &header, 1, lists).unwrap();
	let mut inter = Inter::new(&picture).unwrap();
	let mut frame = Frame::new(&picture, 1).unwrap();
	let mut segment = picture.segment(&data).unwrap();
	let mut unit = CodingTreeUnit::new().unwrap();
	for (index, expected) in expected.iter().enumerate() {
		assert!(segment.read(&mut unit).unwrap(), "seed {seed}, unit {index}");
		let actual = Expected {
			sao: Some(unit.sao()),
			coding_units: unit.coding_units().collect(),
			prediction_units: unit.prediction_units().collect(),
		};
		assert_eq!(&actual, expected, "seed {seed}, unit {index}");
		assert_eq!(unit.transform_units().count(), 0);
		vectors += actual.prediction_units.len();
		inter.predict(&references, &unit, &mut frame).unwrap();
	}
	for component in 0..3 {
		let (at, stride) = frame.layout(component > 0);
		let (width, height) = if component > 0 {
			(width / 2, height / 2)
		} else {
			(width, height)
		};
		for row in frame.plane(component)[at..].chunks(stride).take(height as usize) {
			assert!(row[..width as usize].iter().all(|&it| it == 77), "seed {seed}");
		}
	}
	assert!(!segment.read(&mut unit).unwrap());
	assert!(picture.is_complete());
	vectors
}

#[test]
fn inter_units_read_back() {
	let vectors: usize = (0..300).map(|seed| inter_units(seed, 208, 176)).sum();
	assert!(vectors > 10_000, "{vectors}");
}

/// A single unit, small enough for Miri.
#[test]
fn one_inter_unit_reads_back() {
	assert!(inter_units(1, 16, 16) > 0);
}

/// Every Main fixture parses to its end, and each other one is refused.
#[test]
fn fixtures_decode() {
	/// Main 10, 4:4:4, and a lossless stream whose only profile is that of the range extensions.
	const REFUSED: [&str; 3] = [
		"main10_64x64_hdr10_5f.h265",
		"main444_64x64_scaling_5f.h265",
		"main_32x32_lossless_2f.h265",
	];
	for name in FIXTURES {
		let data = fixture(name);
		let mut parser = Parser::new(MAX_BYTES);
		let mut rest = &data[..];
		let mut picture: Option<Picture> = None;
		let mut unit = CodingTreeUnit::new().unwrap();
		let mut units = 0;
		while let Some(next) = parser.next(&mut rest).unwrap() {
			let Unit::Slice { nalu, header, sps, pps } = next else {
				continue;
			};
			if REFUSED.contains(&name) {
				assert!(
					matches!(sps.check_decoder_scope(), Err(ParseError::Unsupported(_))),
					"{name}"
				);
				assert!(
					matches!(Picture::new(&sps, &pps), Err(ParseError::Unsupported(_))),
					"{name}"
				);
				units = 1;
				break;
			}
			sps.check_decoder_scope().unwrap();
			if header.first_slice_segment_in_pic_flag {
				assert!(picture.as_ref().is_none_or(Picture::is_complete), "{name}");
				picture = Some(Picture::new(&sps, &pps).unwrap());
			}
			let data = SliceData::new(&nalu, &header).unwrap();
			let mut segment = picture.as_mut().unwrap().segment(&data).unwrap();
			while segment.read(&mut unit).unwrap() {
				units += 1;
			}
		}
		assert!(units > 0, "{name}");
	}
}

/// A segment that is missing, repeated or cut short fails, and nothing follows it.
#[test]
fn segments_must_continue() {
	let data = fixture("main_200x130_wpp_slices_5f.h265");
	let mut parser = Parser::new(MAX_BYTES);
	let mut rest = &data[..];
	let mut segments = Vec::new();
	let mut sets = None;
	while let Some(next) = parser.next(&mut rest).unwrap() {
		let Unit::Slice { nalu, header, sps, pps } = next else {
			continue;
		};
		if header.first_slice_segment_in_pic_flag && !segments.is_empty() {
			break;
		}
		sets = Some((sps, pps));
		segments.push((nalu, header));
	}
	assert!(segments.len() > 1);
	let (sps, pps) = sets.unwrap();
	let mut unit = CodingTreeUnit::new().unwrap();
	let mut read = |picture: &mut Picture, data: &SliceData| -> Result<(), ParseError> {
		let mut segment = picture.segment(data)?;
		while segment.read(&mut unit)? {}
		Ok(())
	};
	let data: Vec<_> = segments
		.iter()
		.map(|(nalu, header)| SliceData::new(nalu, header).unwrap())
		.collect();

	let mut picture = Picture::new(&sps, &pps).unwrap();
	assert!(read(&mut picture, &data[1]).is_err(), "the first segment is missing");
	for data in &data {
		read(&mut picture, data).unwrap();
	}
	assert!(picture.is_complete());
	assert!(read(&mut picture, &data[0]).is_err(), "the picture is complete");

	let mut picture = Picture::new(&sps, &pps).unwrap();
	read(&mut picture, &data[0]).unwrap();
	assert!(read(&mut picture, &data[0]).is_err(), "a segment comes twice");

	let (nalu, header) = &segments[0];
	let short = Nalu::new(&nalu.data()[..nalu.data().len() - 4], MAX_BYTES).unwrap();
	let short = SliceData::new(&short, header).unwrap();
	let mut picture = Picture::new(&sps, &pps).unwrap();
	assert!(read(&mut picture, &short).is_err(), "a segment is cut short");
	assert!(read(&mut picture, &data[1]).is_err(), "nothing follows a failure");
	assert!(!picture.is_complete());

	let mut picture = Picture::new(&sps, &pps).unwrap();
	drop(picture.segment(&data[0]).unwrap());
	assert!(read(&mut picture, &data[1]).is_err(), "nothing follows what isn't read");
}

/// Flipped bits and lost bytes never panic, and what still parses holds together.
#[test]
fn damaged_streams() {
	let mut random = Random(265);
	for name in FIXTURES {
		let data = fixture(name);
		for _ in 0..200 {
			let mut data = data.clone();
			for _ in 0..1 + random.below(4) {
				let at = random.below(data.len() as u32) as usize;
				data[at] ^= 1 << random.below(8);
			}
			if random.below(4) == 0 {
				data.truncate(random.below(data.len() as u32) as usize);
			}
			crate::fuzz::decode(&data);
		}
	}
}

/// The kernels agree with their scalar twins for each size and mode, of luma and chroma, with and without the strong filter,
/// with each kind of residual and each QP, whichever neighbours there are.
#[test]
fn kernels_match_scalar() {
	mc::each_vectors(|_| {
		let mut random = Random(911);
		for index in 0..4 * 35 * 256_u32 {
			let (size, mode, flags) = (index % 4, index / 4 % 35, index / 140);
			let mut data = vec![size as u8, mode as u8, flags as u8, random.below(52) as u8];
			let available = match random.below(4) {
				0 => random.next(),
				1 => random.next() | random.next(),
				_ => u64::MAX,
			};
			data.extend(&available.to_le_bytes()[..5]);
			// Neighbours that are close to a line take the strong filter, and extreme ones reach every limit.
			let base = random.below(200) as u8;
			let spread = random.below(3);
			data.extend((0..LINE).map(|_| match spread {
				0 => base + random.below(5) as u8,
				1 => [0, 255][random.below(2) as usize],
				_ => random.next() as u8,
			}));
			let (count, inner, quiet) = (
				[0, 1, 4, 40, 1100][random.below(5) as usize],
				random.below(6),
				random.below(16),
			);
			for _ in 0..count {
				let level = if quiet == 0 {
					[i16::MIN, i16::MAX][random.below(2) as usize]
				} else {
					random.next() as i16 >> quiet
				};
				data.extend([random.below(1 << inner) as u8, random.below(1 << inner) as u8]);
				data.extend(level.to_le_bytes());
			}
			crate::fuzz::intra_kernels(&data);
		}
	});
}

/// A block of each kind of residual, few enough for Miri.
#[test]
fn one_block_of_each_kind_matches_scalar() {
	for (size, mode, flags) in [(0, 26, 0b01101), (1, 0, 0b10111), (0, 1, 0b11001), (1, 34, 0b00110)] {
		let mut data = vec![size, mode, flags, 30, 0xff, 0xff, 0xff, 0xff, 0xff];
		data.extend((0..LINE).map(|at| at as u8 ^ 0x5a));
		data.extend([0, 0, 200, 0, 1, 2, 0xf0, 0xff]);
		crate::fuzz::intra_kernels(&data);
	}
}

/// A block leaves nothing for those after it, whichever sizes and kinds they have.
#[test]
fn residuals_leave_nothing() {
	let mut random = Random(150);
	let mut reused = Residual::new();
	for _ in 0..20_000 {
		let log2_size = 2 + random.below(4);
		let kind = match random.below(4) {
			0 if log2_size == 2 => Kind::Sine,
			1 => Kind::Skip,
			2 => Kind::Bypass,
			_ => Kind::Cosine,
		};
		let mut fresh = Residual::new();
		reused.start(log2_size);
		fresh.start(log2_size);
		for _ in 0..random.below(8) {
			// Some are outside of the block, which takes none of those.
			let (at, value) = (random.below(1024) as u16, random.next() as i16);
			reused.set(at, value);
			fresh.set(at, value);
		}
		let mut samples = [[128; 1024]; 2];
		for (residual, samples) in [&mut reused, &mut fresh].into_iter().zip(&mut samples) {
			residual.invert(kind);
			assert!(residual.add(samples, 1 << log2_size));
		}
		assert_eq!(samples[0], samples[1], "{kind:?} of 2^{log2_size}");
	}
}

/// `QpC` is that of table 8-10, and the offsets can't leave it.
#[test]
fn chroma_qps() {
	let table = [29, 30, 31, 32, 33, 33, 34, 34, 35, 35, 36, 36, 37, 37];
	for sum in -70..70 {
		let expected = match sum {
			..0 => 0,
			0..30 => sum,
			30..44 => table[sum as usize - 30],
			44..58 => sum - 6,
			_ => 51,
		};
		assert_eq!(i32::from(chroma_qp(sum)), expected);
	}
}

/// The kernels refuse what no block has, and leave the samples alone.
#[test]
fn kernels_refuse() {
	let line = [9; LINE];
	let mut samples = [1; 64];
	for (length, stride, log2_size, mode) in [
		(63, 8, 3, 0),
		(64, 7, 3, 0),
		(64, usize::MAX, 3, 0),
		(64, 8, 3, 35),
		(64, 8, 1, 0),
		(64, 8, 6, 0),
	] {
		let samples = &mut samples[..length];
		assert!(!predict(samples, stride, &line, 0, log2_size, mode, true, false));
	}
	let mut residual = Residual::new();
	residual.start(3);
	residual.set(0, 100);
	assert!(!residual.add(&mut samples[..63], 8));
	assert!(!residual.add(&mut samples, 7));
	assert!(!residual.add(&mut samples, usize::MAX));
	assert_eq!(samples, [1; 64]);
}

/// The scope is progressive 8-bit 4:2:0 Main within its level.
#[test]
fn scope() {
	let mut parser = Parser::new(MAX_BYTES);
	let data = fixture("main_64x64_bframes_10f.h265");
	let mut units = Units::new(&data);
	while let Some(nalu) = units.next(MAX_BYTES).unwrap() {
		if nalu.kind() <= 34 && nalu.kind() >= 32 {
			parser.parse_unit(nalu, nalu.data().len()).unwrap();
		}
	}
	let sps = (*parser.sps(0).unwrap()).clone();
	sps.check_decoder_scope().unwrap();
	let refused = |change: &dyn Fn(&mut Sps)| {
		let mut sps = sps.clone();
		change(&mut sps);
		assert!(sps.check_decoder_scope().is_err());
	};
	refused(&|sps| sps.bit_depth_luma_minus8 = 2);
	refused(&|sps| sps.bit_depth_chroma_minus8 = 2);
	refused(&|sps| sps.chroma_format_idc = 2);
	refused(&|sps| {
		sps.profile_tier_level.general.profile_idc = 2;
		sps.profile_tier_level.general.profile_compatibility_flag = [false; 32];
	});
	refused(&|sps| sps.profile_tier_level.general_level_idc = 0);
	refused(&|sps| (sps.pic_width_in_luma_samples, sps.pic_height_in_luma_samples) = (8192, 8192));
}

/// The limits are those of tables 8-12 and 8-13, at the ends of what a stream can say too.
#[test]
fn filter_limits() {
	assert_eq!(deblock_limits(26, 0, 0, 1), (16, 1));
	assert_eq!(deblock_limits(26, 0, 1, 1), (16, 2));
	assert_eq!(deblock_limits(0, -6, -6, 1), (0, 0));
	assert_eq!(deblock_limits(51, 6, 6, 2), (64, 24));
}

/// Each class of samples takes its own offset (8.7.3.2).
#[test]
fn sao_classes() {
	let offsets = [1, 2, 3, 4];
	let sao = |center: u8, a: u8, b: u8, band| sao_samples([center; 16], [a; 16], [b; 16], band, offsets)[0];
	for (a, b, wanted) in [
		(128, 128, 128),
		(129, 129, 129),
		(129, 128, 130),
		(127, 128, 131),
		(127, 127, 132),
	] {
		assert_eq!(sao(128, a, b, None), wanted);
	}
	assert_eq!(sao(135, 0, 0, Some(17)), 135);
	assert_eq!(sao(136, 0, 0, Some(17)), 137);
	assert_eq!(sao(167, 0, 0, Some(17)), 171);
	assert_eq!(sao(168, 0, 0, Some(17)), 168);
	// The bands wrap around.
	assert_eq!(sao(0, 0, 0, Some(31)), 2);
}

/// The kernels of the loop filters agree with their scalar twins, on edges that are flat enough for each filter and on any others.
#[test]
fn filters_match_scalar() {
	mc::each_vectors(|_| {
		let mut random = Random(872);
		for index in 0..200_000_u32 {
			let (base, spread, step) = (random.below(256), 1 + random.below(1 << (index % 9)), random.below(24));
			let mut data: Vec<u8> = (0..crate::fuzz::FILTER_BYTES).map(|_| random.next() as u8).collect();
			for (at, sample) in data[..128].iter_mut().enumerate() {
				let side = if at < 64 { 0 } else { step };
				*sample = (base + side + random.below(spread)).min(255) as u8;
			}
			crate::fuzz::filter_kernels(&data);
		}
	});
}

/// Calling `Kind::Sine` on a block larger than 4x4 does not shrink the dirty-row high-water mark.
#[test]
fn idst4_preserves_dirty_rows() {
	let mut residual = Residual::new();
	residual.start(4);
	residual.set((8 << 5) | 3, 500);
	residual.invert(Kind::Sine);
	residual.start(4);
	residual.invert(Kind::Skip);
	let mut samples = [120u8; 16 * 16];
	assert!(residual.add(&mut samples, 16));
	assert_eq!(samples, [120u8; 16 * 16]);
}

#[test]
fn decoder_api_rejects_missing_annex_b_start_code() {
	let mut decoder = Decoder::new();
	assert!(matches!(
		decoder.decode_access_unit(&[], 0),
		Err(DecodeError::Parse(ParseError::Invalid("annex_b_start_code")))
	));
	assert!(matches!(
		decoder.decode_access_unit(&[1, 2, 3], 0),
		Err(DecodeError::Parse(ParseError::Invalid("annex_b_start_code")))
	));
}

/// The access units of a fixture, each a list of NAL units.
fn access_units(name: &str) -> Vec<Vec<Vec<u8>>> {
	let data = fixture(name);
	let mut units = Units::new(&data);
	let (mut all, mut has_slice) = (vec![Vec::new()], false);
	while let Some(nalu) = units.next(MAX_BYTES).unwrap() {
		let (starts, is_slice) = crate::au_boundary(nalu.data()).unwrap();
		if starts && has_slice {
			all.push(Vec::new());
			has_slice = false;
		}
		has_slice |= is_slice;
		all.last_mut().unwrap().push(nalu.data().to_vec());
	}
	all
}

fn annex_b(units: &[Vec<u8>]) -> Vec<u8> {
	let mut all = Vec::new();
	for unit in units {
		all.extend([0, 0, 1]);
		all.extend(unit);
	}
	all
}

fn kind(unit: &[u8]) -> u8 {
	unit[0] >> 1
}

/// The tags of the pictures that are ready.
fn ready(decoder: &mut Decoder) -> Vec<u64> {
	std::iter::from_fn(|| decoder.next_picture().map(DecodedPicture::tag)).collect()
}

/// A picture that starts a bitstream drops none of the one before it, though the same picture after an end of sequence may ask to
/// (C.5.2.2).
#[test]
fn an_end_of_bitstream_drops_no_picture() {
	let units = access_units("main_64x64_bframes_10f.h265");
	for (end, kept) in [([37 << 1, 1], true), ([36 << 1, 1], false)] {
		let mut decoder = Decoder::new();
		let mut tags = Vec::new();
		for (tag, unit) in units[..4].iter().enumerate() {
			let mut unit = unit.clone();
			if tag == 3 {
				unit.push(end.to_vec());
			}
			assert_eq!(
				decoder.decode_access_unit(&annex_b(&unit), tag as u64).unwrap().lost,
				None
			);
			tags.extend(ready(&mut decoder));
		}
		assert!(tags.len() < 4, "the stream reorders its pictures");
		let mut next = units[0].clone();
		// `no_output_of_prior_pics_flag`, after `first_slice_segment_in_pic_flag`.
		let slice = next.iter_mut().find(|unit| kind(unit) < 32).unwrap();
		assert!([19, 20].contains(&kind(slice)));
		slice[2] |= 0x40;
		assert_eq!(decoder.decode_access_unit(&annex_b(&next), 4).unwrap().lost, None);
		decoder.flush();
		tags.extend(ready(&mut decoder));
		assert_eq!(tags.pop(), Some(4));
		tags.sort_unstable();
		assert_eq!(tags == [0, 1, 2, 3], kept, "{tags:?}");
	}
}

/// A damaged VPS doesn't matter, and other damaged parameter sets fail the access unit but not the sets after them.
#[test]
fn damaged_parameter_sets() {
	let unit = access_units("main_64x64_bframes_10f.h265").swap_remove(0);
	let position = |wanted| unit.iter().position(|unit| kind(unit) == wanted).unwrap();
	let truncated = |at: usize| unit[at][..4].to_vec();

	let mut damaged = unit.clone();
	damaged[position(32)] = truncated(position(32));
	let mut decoder = Decoder::new();
	assert_eq!(decoder.decode_access_unit(&annex_b(&damaged), 0).unwrap().lost, None);

	let mut damaged = unit.clone();
	damaged.insert(position(33), truncated(position(33)));
	let mut decoder = Decoder::new();
	assert!(matches!(
		decoder.decode_access_unit(&annex_b(&damaged), 0),
		Err(DecodeError::Parse(_))
	));
	let slices: Vec<_> = unit.iter().filter(|unit| kind(unit) < 32).cloned().collect();
	assert_eq!(decoder.decode_access_unit(&annex_b(&slices), 1).unwrap().lost, None);
	decoder.flush();
	assert_eq!(ready(&mut decoder), [1]);
}

/// A decoder that took the first access units of a stream, with their numbers as tags.
fn joined(units: &[Vec<Vec<u8>>]) -> Decoder {
	let mut decoder = Decoder::new();
	for (tag, unit) in units.iter().enumerate() {
		assert_eq!(
			decoder.decode_access_unit(&annex_b(unit), tag as u64).unwrap().lost,
			None
		);
	}
	decoder
}

/// Every segment of a picture has the type, the parameter sets, the order count and the references of its first.
#[test]
fn segments_of_another_picture_lose_it() {
	let units = access_units("main_200x130_wpp_slices_5f.h265");
	let unit = &units[1];
	let segments: Vec<usize> = (0..unit.len()).filter(|&at| kind(&unit[at]) < 32).collect();
	assert!(segments.len() > 1);
	let find = |wanted| units[0].iter().find(|unit| kind(unit) == wanted).unwrap();
	let (sps, pps) = (find(33), find(34));
	// What is wrong with the picture, if its segment `at` is `segment`, with `sets` before it.
	let lost = |at: usize, sets: &[Vec<u8>], segment: Vec<u8>| {
		let mut decoder = joined(&units[..1]);
		let other = annex_b(&[crate::fuzz::under_pps_15(pps).unwrap()]);
		assert!(!decoder.decode_access_unit(&other, 1).unwrap().picture);
		let mut unit = unit.clone();
		unit.splice(at..=at, sets.iter().cloned().chain([segment]));
		let result = decoder.decode_access_unit(&annex_b(&unit), 2);
		decoder.flush();
		let came = ready(&mut decoder).contains(&2);
		assert_eq!(came, result.is_ok_and(|it| it.lost.is_none()));
		result.map(|it| it.lost)
	};
	let invalid = |what| Ok(Some(DecodeError::Parse(ParseError::Invalid(what))));

	let mut seen = std::collections::BTreeSet::new();
	for &at in &segments[1..] {
		let segment = &unit[at];
		// The parameter sets may come again.
		assert_eq!(lost(at, &[sps.clone(), pps.clone()], segment.clone()), Ok(None));
		assert_eq!(
			lost(at, &[], crate::fuzz::under_pps_15(segment).unwrap()),
			invalid("slice_pic_parameter_set_id")
		);
		for other in [0, 1, 9].into_iter().filter(|&it| it != kind(segment)) {
			let mut segment = segment.clone();
			segment[0] = other << 1;
			assert_eq!(lost(at, &[], segment), invalid("nal_unit_type"));
		}
		let mut higher = segment.clone();
		higher[1] += 1;
		assert_eq!(lost(at, &[], higher), invalid("nuh_temporal_id_plus1"));
		// Any other bit of the header.
		for bit in 16..16 + 64 {
			let mut segment = segment.clone();
			segment[bit / 8] ^= 0x80 >> (bit % 8);
			if let Ok(Some(DecodeError::Parse(ParseError::Invalid(what)))) = lost(at, &[], segment) {
				seen.insert(what);
			}
		}
		// Parameter sets of the same ids that say something else.
		for set in [sps, pps] {
			for bit in 16..8 * set.len() {
				let mut set = set.clone();
				set[bit / 8] ^= 0x80 >> (bit % 8);
				if let Ok(Some(DecodeError::Parse(ParseError::Invalid(what)))) = lost(at, &[set], segment.clone()) {
					seen.insert(what);
				}
			}
		}
	}
	for what in [
		"slice_pic_order_cnt_lsb",
		"short_term_ref_pic_set",
		"slice_temporal_mvp_enabled_flag",
		"seq_parameter_set_rbsp",
		"pic_parameter_set_rbsp",
	] {
		assert!(seen.contains(what), "{what} isn't among {seen:?}");
	}
}

/// However an IRAP picture is lost, nothing after it is predicted from what came before it, and its leading pictures are left out.
#[test]
fn a_lost_irap_ends_prediction() {
	let units = access_units("main_200x130_wpp_slices_5f.h265");
	let irap = &units[0];
	let at = |wanted: fn(u8) -> bool| irap.iter().position(|unit| wanted(kind(unit))).unwrap();
	let (first, last) = (at(|kind| kind < 32), irap.len() - 1);
	assert!(kind(&irap[last]) < 32 && last > first);
	let changed = |change: &dyn Fn(&mut Vec<Vec<u8>>)| {
		let mut unit = irap.clone();
		change(&mut unit);
		unit
	};
	let end = vec![36 << 1, 1];
	let damaged = [
		(
			"of a missing PPS",
			changed(&|unit| unit[first] = crate::fuzz::under_pps_15(&unit[first]).unwrap()),
		),
		(
			"cut short",
			changed(&|unit| {
				let half = unit[first].len() / 2;
				unit[first].truncate(half);
			}),
		),
		("without its first segment", changed(&|unit| drop(unit.remove(first)))),
		("without its last segment", changed(&|unit| drop(unit.pop()))),
		(
			"without its last segment before an end of sequence",
			changed(&|unit| unit[last] = end.clone()),
		),
		(
			"of a damaged SPS",
			changed(&|unit| unit[at(|kind| kind == 33)].truncate(4)),
		),
		(
			"before a unit over the budget",
			changed(&|unit| unit.push(vec![0xff; decoder::MAX_NAL_BYTES + 1])),
		),
		("of a segment of another type", changed(&|unit| unit[last][0] = 1 << 1)),
		(
			"of segments of two pictures",
			changed(&|unit| unit.push(irap[first].clone())),
		),
	];
	for (what, damaged) in damaged {
		let mut decoder = joined(&units[..3]);
		let result = decoder.decode_access_unit(&annex_b(&damaged), 3);
		assert!(
			!matches!(result, Ok(AccessUnit { lost: None, .. })),
			"an IRAP picture {what}"
		);
		// The pictures before it still come out.
		let mut tags = ready(&mut decoder);
		tags.sort_unstable();
		assert_eq!(tags, [0, 1, 2], "{what}");

		// The parameter sets that it may have damaged.
		let sets: Vec<_> = irap
			.iter()
			.filter(|unit| (32..35).contains(&kind(unit)))
			.cloned()
			.collect();
		assert!(!decoder.decode_access_unit(&annex_b(&sets), 4).unwrap().picture);
		let leading: Vec<_> = units[3]
			.iter()
			.map(|unit| {
				let mut unit = unit.clone();
				if kind(&unit) < 32 {
					unit[0] = 9 << 1;
				}
				unit
			})
			.collect();
		let leading = decoder.decode_access_unit(&annex_b(&leading), 5).unwrap();
		assert!(leading.picture && leading.lost.is_none(), "{what}: {leading:?}");
		assert_eq!(
			decoder.decode_access_unit(&annex_b(&units[3]), 6).unwrap().lost,
			Some(DecodeError::Dpb(crate::dpb::Error::MissingReference)),
			"{what}"
		);
		for (tag, unit) in (7..).zip(&units) {
			assert_eq!(
				decoder.decode_access_unit(&annex_b(unit), tag).unwrap().lost,
				None,
				"{what}"
			);
		}
		decoder.flush();
		let mut tags = ready(&mut decoder);
		tags.sort_unstable();
		assert_eq!(tags, [7, 8, 9, 10, 11], "{what}");
	}
}

/// The leading pictures of an IRAP picture outside of the decoder's scope are refused as it is, rather than left out without a word.
#[test]
fn leading_pictures_of_a_refused_irap_are_refused() {
	let refused = |result| matches!(result, Err(DecodeError::Unsupported(_)));
	let units = access_units("main_64x64_bframes_10f.h265");
	let main10 = access_units("main10_64x64_hdr10_5f.h265");
	let mut decoder = joined(&units[..1]);
	assert!(refused(decoder.decode_access_unit(&annex_b(&main10[0]), 1)));
	let mut leading = main10[1].clone();
	for unit in leading.iter_mut().filter(|unit| kind(unit) < 32) {
		unit[0] = 9 << 1;
	}
	for tag in 2..4 {
		assert!(refused(decoder.decode_access_unit(&annex_b(&leading), tag)));
	}
	// The next IRAP picture that is lost for another reason ends that, as one that decodes does.
	let mut cut = units[0].clone();
	cut.last_mut().unwrap().truncate(8);
	assert!(decoder.decode_access_unit(&annex_b(&cut), 4).unwrap().lost.is_some());
	assert_eq!(decoder.decode_access_unit(&annex_b(&leading), 5).unwrap().lost, None);
	assert_eq!(decoder.decode_access_unit(&annex_b(&units[0]), 6).unwrap().lost, None);
	decoder.flush();
	assert_eq!(ready(&mut decoder), [0, 6]);
}

/// An access unit has one picture, before the end of its sequence.
#[test]
fn nothing_follows_the_end_of_a_sequence() {
	let units = access_units("main_64x64_bframes_10f.h265");
	let slices: Vec<_> = units[0].iter().filter(|unit| kind(unit) < 32).cloned().collect();
	for end in [vec![36 << 1, 1], vec![37 << 1, 1]] {
		let refused = Err(DecodeError::Parse(ParseError::Invalid(
			"slice segment after the end of its sequence",
		)));
		let mut decoder = Decoder::new();
		let two = [&units[0][..], std::slice::from_ref(&end), &slices].concat();
		assert_eq!(decoder.decode_access_unit(&annex_b(&two), 0), refused);
		// The first was complete, and comes out once. Nothing may refer to it instead of the second.
		assert_eq!(ready(&mut decoder), [0]);
		assert!(
			decoder
				.decode_access_unit(&annex_b(&units[1]), 1)
				.unwrap()
				.lost
				.is_some()
		);

		let mut decoder = Decoder::new();
		let late = [&[end], &units[0][..]].concat();
		assert_eq!(decoder.decode_access_unit(&annex_b(&late), 0), refused);
		decoder.flush();
		assert!(ready(&mut decoder).is_empty());
	}
}

#[test]
fn decoder_api_decodes_picture_with_filters_and_inter() {
	let mut decoder = Decoder::new();
	let data = fixture("main_64x64_bframes_10f.h265");
	let mut units = Units::new(&data);
	let mut access_unit = Vec::new();
	let mut seen_picture = false;
	while let Some(nalu) = units.next(MAX_BYTES).unwrap() {
		let first = nalu.is_slice() && nalu.payload().first().is_some_and(|byte| byte & 0x80 != 0);
		if first && seen_picture {
			break;
		}
		access_unit.extend([0, 0, 0, 1]);
		access_unit.extend(nalu.data());
		seen_picture |= first;
	}
	let result = decoder.decode_access_unit(&access_unit, 7).unwrap();
	assert!(result.picture);
	decoder.flush();
	assert!(decoder.next_picture().is_some());
}

/// A partial picture leaves syntax, motion, reconstruction and filter state behind.
/// Decode another sequence into the same pool and compare every sample with a new decoder.
#[test]
fn reuse_after_loss_and_resize() {
	fn samples(picture: &DecodedPicture) -> Vec<u8> {
		let planes = picture.planes();
		[planes.y, planes.cb, planes.cr]
			.into_iter()
			.flat_map(PlaneRef::rows)
			.flatten()
			.copied()
			.collect()
	}

	let mut decoder = Decoder::new();
	let mut held = Vec::new();
	for name in [
		"main_64x64_bframes_10f.h265",
		"main_64x64_weightp_8f.h265",
		"main_200x130_wpp_slices_5f.h265",
		"main_32x32_lossless_2f.h265",
		"main_64x64_bframes_10f.h265",
	] {
		let units = access_units(name);
		if name == "main_32x32_lossless_2f.h265" {
			// This range extensions picture cannot replace the Main decoder's buffers.
			assert_eq!(
				decoder.decode_access_unit(&annex_b(&units[0]), 99),
				Err(DecodeError::Unsupported("general_profile_idc"))
			);
			continue;
		}
		let mut damaged = units[0].clone();
		// Fail the last slice after the first slice of the two-slice fixture has decoded.
		let slice = damaged.iter_mut().rev().find(|nalu| kind(nalu) < 32).unwrap();
		slice.truncate(slice.len() / 2);
		let loss = decoder.decode_access_unit(&annex_b(&damaged), 99).unwrap();
		assert!(loss.lost.is_some(), "{name}");
		assert!(decoder.next_picture().is_none());
		let mut fresh = Decoder::new();
		for (tag, unit) in (0..).zip(&units) {
			let bytes = annex_b(unit);
			for target in [&mut fresh, &mut decoder] {
				assert_eq!(target.decode_access_unit(&bytes, tag).unwrap().lost, None);
			}
		}
		fresh.flush();
		decoder.flush();
		for index in 0..units.len() {
			let expected = fresh.next_picture().unwrap();
			let actual = decoder.next_picture().unwrap();
			assert_eq!(actual.tag(), expected.tag());
			assert_eq!((actual.width(), actual.height()), (expected.width(), expected.height()));
			assert_eq!(samples(actual), samples(expected), "{name} picture {index}");
			if index == 0 {
				held.push((actual.clone(), samples(expected)));
			}
		}
		assert!(decoder.next_picture().is_none());
		for (picture, original) in &held {
			assert_eq!(&samples(picture), original, "a retained output changed");
		}
	}
}

#[test]
fn decode_error_source_chains_underlying_errors() {
	use std::error::Error as _;

	let parse = DecodeError::from(ParseError::Budget);
	assert_eq!(parse, DecodeError::Parse(ParseError::Budget));
	assert_eq!(
		parse.source().and_then(|err| err.downcast_ref::<ParseError>()),
		Some(&ParseError::Budget)
	);

	let dpb = DecodeError::from(crate::dpb::Error::MissingReference);
	assert_eq!(dpb, DecodeError::Dpb(crate::dpb::Error::MissingReference));
	assert_eq!(
		dpb.source().and_then(|err| err.downcast_ref::<crate::dpb::Error>()),
		Some(&crate::dpb::Error::MissingReference)
	);

	let unsupported = DecodeError::from(ParseError::Unsupported("general_profile_idc"));
	assert_eq!(unsupported, DecodeError::Unsupported("general_profile_idc"));
	assert!(unsupported.source().is_none());
	assert!(DecodeError::Incomplete.source().is_none());
}

#[test]
fn plane_ref_rows_handles_valid_and_hostile_layouts() {
	// Valid cropped plane without trailing padding after the final row.
	let data = [1, 2, 3, 99, 4, 5, 6];
	let valid = PlaneRef {
		data: &data,
		stride: 4,
		width: 3,
		height: 2,
	};
	assert_eq!(valid.rows().collect::<Vec<_>>(), [&[1, 2, 3][..], &[4, 5, 6][..]]);

	// Extra trailing data beyond `height` rows is ignored.
	let padded = PlaneRef {
		data: &[1, 2, 3, 4, 5, 6, 7, 8, 9],
		stride: 3,
		width: 2,
		height: 2,
	};
	assert_eq!(padded.rows().collect::<Vec<_>>(), [&[1, 2][..], &[4, 5][..]]);

	// Degenerate or hostile fields stop early without panicking.
	let zero_height = PlaneRef {
		data: &[],
		stride: 0,
		width: 0,
		height: 0,
	};
	assert!(zero_height.rows().next().is_none());

	let zero_stride = PlaneRef {
		data: &[1, 2, 3],
		stride: 0,
		width: 2,
		height: 2,
	};
	assert_eq!(zero_stride.rows().collect::<Vec<_>>(), [&[1, 2][..], &[1, 2][..]]);

	let short = PlaneRef {
		data: &[1, 2, 3, 4, 5],
		stride: 4,
		width: 3,
		height: 2,
	};
	assert_eq!(short.rows().collect::<Vec<_>>(), [&[1, 2, 3][..]]);

	let overflow = PlaneRef {
		data: &[1, 2, 3],
		stride: usize::MAX,
		width: 2,
		height: 3,
	};
	assert_eq!(overflow.rows().collect::<Vec<_>>(), [&[1, 2][..]]);
}
