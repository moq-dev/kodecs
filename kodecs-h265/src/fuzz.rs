//! The fuzz target's body, which the tests also run over the fixtures.

use crate::{Parser, Sps, SpsMetadata, Units, Vps};

/// The byte budget: larger than any NAL unit a fuzz input holds.
const MAX_BYTES: usize = 1 << 24;

/// A 1280x720 Main x265 encode's SPS, which has a VUI.
pub(crate) const SPS: &[u8] = &[
	0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x5d, 0xa0,
	0x02, 0x80, 0x80, 0x2d, 0x16, 0x59, 0x59, 0xa4, 0x93, 0x2b, 0xc0, 0x5a, 0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00,
	0x00, 0x03, 0x00, 0x3c, 0x10,
];

/// Parses every NAL unit of an Annex B stream, checking what the parses must agree on.
pub fn stream(data: &[u8]) {
	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(data);
	// The independent slice segment a dependent one inherits from.
	let mut independent = None;
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		match nalu.kind() {
			32 => {
				let _ = Vps::parse(&nalu);
				let _ = parser.parse_vps(&nalu);
			}
			33 => {
				let metadata = SpsMetadata::parse(&nalu);
				if let Ok(sps) = Sps::parse(&nalu) {
					let metadata = metadata.expect("a complete SPS has metadata");
					assert_eq!(metadata.seq_parameter_set_id, sps.seq_parameter_set_id);
					assert_eq!(metadata.pic_width_in_luma_samples, sps.pic_width_in_luma_samples);
				}
				let _ = parser.parse_sps(&nalu);
			}
			34 => {
				let _ = parser.parse_pps(&nalu);
			}
			_ if nalu.is_slice() => {
				let bits = 8 * nalu.data().len();
				let Ok(mut slice) = parser.parse_slice(&nalu) else {
					continue;
				};
				let header = &slice;
				assert!(
					(header.header_bit_size as usize) < bits,
					"slice data follows the header"
				);
				if !header.dependent_slice_segment_flag {
					independent = Some(slice);
				} else if let Some(header) = &independent {
					slice.inherit(header).expect("memory for a slice header");
					assert_eq!(slice.type_, header.type_);
				}
			}
			_ => {}
		}
	}
}

#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
pub use crate::decode::mc::check::Memory;

/// Compares the kernels with their scalar twins, with each of this CPU's vectors. The first byte of `data` picks between those of
/// intra prediction and residuals, of the loop filters, and of inter prediction, whose buffers are placed in `memory`.
#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
pub fn kernels<M: Memory>(data: &[u8], memory: &mut [M; 2]) {
	match data {
		[pick, rest @ ..] if pick & 3 == 2 => crate::decode::mc::each_vectors(|_| filter_kernels(rest)),
		[pick, rest @ ..] if pick & 1 == 0 => crate::decode::mc::each_vectors(|_| intra_kernels(rest)),
		[_, rest @ ..] => inter_kernels(rest, memory),
		[] => {}
	}
}

/// The first bytes of `data` pick a block, and the others are its samples.
#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
fn inter_kernels<M: Memory>(data: &[u8], memory: &mut [M; 2]) {
	use crate::decode::mc;

	let [shape, across, down, pads, denominator, w0, w1, o0, o1, samples @ ..] = data else {
		return;
	};
	if samples.is_empty() {
		return;
	}
	let shapes = mc::check::shapes();
	let (width, height) = shapes[usize::from(*shape) % shapes.len()];
	let weight = |weight: u8, offset: u8| mc::Weight {
		weight: i16::from(weight) * 3 / 2 - 128,
		offset: i16::from(offset) - 128,
	};
	let case = mc::check::Case {
		width,
		height,
		across: across & 7,
		down: down & 7,
		src_pad: usize::from(pads & 15),
		dst_pad: usize::from(pads >> 4),
		weights: [weight(*w0, *o0), weight(*w1, *o1)],
		denominator: 6 + u32::from(denominator % 8),
	};
	mc::each_vectors(|_| mc::check::block(case, samples, memory));
}

/// A picture whose inter blocks are predicted, before the buffer has it.
#[cfg(feature = "decode")]
struct Predicted {
	described: crate::dpb::Picture,
	update: crate::PocUpdate,
	sets: crate::dpb::RefPicSet,
	inter: crate::decode::Inter,
	reconstruction: crate::decode::Reconstruction,
	filter: crate::decode::Filter,
	frame: crate::decode::Frame,
	/// Those of the last independent slice segment, if the buffer has its pictures.
	references: Option<crate::decode::References>,
}

/// The pictures that others are predicted from.
#[cfg(feature = "decode")]
#[derive(Default)]
struct Predictor {
	tracker: crate::PocTracker,
	dpb: crate::dpb::Dpb<std::sync::Arc<crate::decode::Frame>>,
	current: Option<Predicted>,
	units: usize,
}

#[cfg(feature = "decode")]
impl Predictor {
	fn start(
		&mut self,
		nalu: &crate::Nalu<'_>,
		header: &crate::SliceHeader,
		sps: &Sps,
		pps: &crate::Pps,
		picture: &crate::decode::Picture,
	) {
		self.finish();
		if self.dpb.should_skip_rasl(nalu.kind()) {
			return;
		}
		if nalu.is_irap() && self.dpb.configure(crate::dpb::MAX_FRAMES, sps).is_err() {
			return;
		}
		let Ok((poc, update)) = self.tracker.derive(nalu, header, sps.log2_max_pic_order_cnt_lsb_minus4) else {
			return;
		};
		let count = i32::try_from(poc.pic_order_cnt).expect("a derived count fits");
		let described = crate::dpb::Picture {
			nalu_type: nalu.kind(),
			no_rasl_output_flag: poc.no_rasl_output_flag,
			pic_order_cnt_val: count,
			no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
			pic_output_flag: header.pic_output_flag,
			short_term_ref_pic_set_size_bits: 0,
		};
		let Ok((sets, _)) = self.dpb.prepare_picture(described, poc, header, sps) else {
			return;
		};
		let mut frame = crate::decode::Frame::new(picture, count).expect("memory for a picture");
		for component in 0..3 {
			let mut value = count as u8;
			for it in frame.plane_mut(component) {
				value = value.wrapping_mul(5).wrapping_add(77);
				*it = value;
			}
		}
		self.current = Some(Predicted {
			described,
			update,
			sets,
			inter: crate::decode::Inter::new(picture).expect("memory for a picture"),
			reconstruction: crate::decode::Reconstruction::new(sps, pps).expect("memory for a picture"),
			filter: crate::decode::Filter::new(picture).expect("memory for a picture"),
			frame,
			references: None,
		});
	}

	/// The next picture restarts the order.
	fn end(&mut self) {
		self.finish();
		self.tracker.end_of_sequence();
	}

	fn slice(&mut self, header: &crate::SliceHeader, picture: &crate::decode::Picture) {
		if let Some(current) = &mut self.current {
			current.references = self.dpb.lists(&current.sets, header).ok().and_then(|lists| {
				crate::decode::References::new(picture, header, current.described.pic_order_cnt_val, lists).ok()
			});
		}
	}

	fn unit(&mut self, unit: &crate::decode::CodingTreeUnit) {
		if let Some(current) = &mut self.current
			&& let Some(references) = &current.references
			&& current.inter.predict(references, unit, &mut current.frame).is_ok()
		{
			// What parses is in its picture, so once it is predicted nothing else stops it.
			let Predicted {
				reconstruction,
				filter,
				inter,
				frame,
				..
			} = current;
			reconstruction.unit(unit, frame).expect("a unit of its picture");
			filter.unit(references, inter, unit).expect("a unit of its picture");
			self.units += unit.prediction_units().count();
		}
	}

	fn finish(&mut self) {
		if let Some(mut current) = self.current.take() {
			// It may miss units.
			current.filter.apply(&mut current.frame).expect("a picture of its own");
			current.frame.extend();
			if self
				.dpb
				.store_picture(current.described, std::sync::Arc::new(current.frame))
				.is_ok()
			{
				self.tracker.commit(current.update);
			}
		}
	}
}

/// Reads the slice data of every picture of an Annex B stream, checking that what parses holds together, and predicts its inter blocks.
/// It returns how many of those it predicted.
#[cfg(feature = "decode")]
pub fn decode(data: &[u8]) -> usize {
	use crate::decode::{CodingTreeUnit, Mode, Picture, SliceData};

	let mut parser = Parser::new(MAX_BYTES);
	let mut units = Units::new(data);
	let mut unit = CodingTreeUnit::new().expect("memory for a coding tree unit");
	let mut picture = None;
	let mut predictor = Predictor::default();
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let (nalu, header, sps, pps) = match parser.parse_unit(nalu, nalu.data().len()) {
			Ok(crate::Unit::Slice { nalu, header, sps, pps }) => (nalu, header, sps, pps),
			Ok(crate::Unit::EndOfSequence { .. } | crate::Unit::EndOfBitstream { .. }) => {
				predictor.end();
				continue;
			}
			_ => continue,
		};
		if header.first_slice_segment_in_pic_flag {
			picture = Picture::new(&sps, &pps).ok();
			assert!(picture.is_none() || sps.check_decoder_scope().is_ok());
			match &picture {
				Some(picture) => predictor.start(&nalu, &header, &sps, &pps, picture),
				None => predictor.finish(),
			}
		}
		let Some(picture) = &mut picture else { continue };
		if !header.dependent_slice_segment_flag {
			predictor.slice(&header, picture);
		}
		let Ok(data) = SliceData::new(&nalu, &header) else {
			continue;
		};
		let Ok(mut segment) = picture.segment(&data) else {
			continue;
		};
		while let Ok(true) = segment.read(&mut unit) {
			predictor.unit(&unit);
			let size = sps.ctb_size_y;
			let (left, top) = (unit.column() * size, unit.row() * size);
			let (width, height) = (
				u32::from(sps.pic_width_in_luma_samples),
				u32::from(sps.pic_height_in_luma_samples),
			);
			let mut covered = 0;
			for it in unit.coding_units() {
				let size = 1 << it.log2_size;
				assert!(left + u32::from(it.x) + size <= width && top + u32::from(it.y) + size <= height);
				assert!((0..=51).contains(&it.qp) && it.luma_modes.iter().all(|&mode| mode < 35));
				covered += size * size;
			}
			assert_eq!(covered, size.min(width - left) * size.min(height - top));
			let samples: usize = unit
				.coding_units()
				.filter(|it| it.mode == Mode::Pcm)
				.map(|it| 3 << (2 * it.log2_size) >> 1)
				.sum();
			assert_eq!(unit.samples().len(), samples);
			let mut levels = unit.levels();
			for it in unit.transform_units() {
				for (component, &count) in it.counts.iter().enumerate() {
					let log2_size = if component == 0 {
						it.log2_size
					} else {
						(it.log2_size - 1).max(2)
					};
					for _ in 0..count {
						let level = levels.next().expect("a level for each that is counted");
						assert!(
							level.value != 0 && (level.at & 31) >> log2_size == 0 && level.at >> 5 >> log2_size == 0
						);
					}
				}
			}
			assert_eq!(levels.count(), 0);
		}
	}
	predictor.units
}

/// Gives an Annex B stream to the public decoder, first in its own access units and then in the damaged ones of [`scrambled`], whose
/// script is `data` from its end. [`Account`] says what has to hold.
#[cfg(feature = "decode")]
pub fn decode_api(data: &[u8]) {
	let mut account = Account::default();
	let mut units = Units::new(data);
	let (mut access_unit, mut has_slice) = (Vec::new(), false);
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let (starts, is_slice) = crate::au_boundary(nalu.data()).unwrap_or((false, false));
		if starts && has_slice {
			account.decode(&std::mem::take(&mut access_unit));
			has_slice = false;
		}
		has_slice |= is_slice;
		access_unit.push(nalu.data().to_vec());
	}
	account.decode(&access_unit);
	account.finish();

	let script: Vec<u8> = data.iter().rev().take(64).copied().collect();
	scrambled(data, &script);
}

/// Decodes an Annex B stream whose access units `script` joins, cuts and damages: with pictures that share one or miss segments,
/// ends of sequences anywhere, and segments of another PPS.
#[cfg(feature = "decode")]
pub(crate) fn scrambled(data: &[u8], script: &[u8]) {
	let mut account = Account::default();
	let mut units = Units::new(data);
	let (mut access_unit, mut has_slice) = (Vec::new(), false);
	let mut script = script.iter().copied().cycle();
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let (starts, is_slice) = crate::au_boundary(nalu.data()).unwrap_or((false, false));
		let step = script.next().unwrap_or(0);
		// Most steps keep the stream as it is, so that some pictures are whole.
		let (join, cut) = (step == 1, step == 2);
		if cut || starts && has_slice && !join {
			account.decode(&std::mem::take(&mut access_unit));
			has_slice = false;
		}
		has_slice |= is_slice;
		let nal = nalu.data();
		match step {
			// Nothing: the unit is missing.
			3 => {}
			4 => access_unit.extend([nal.to_vec(), nal.to_vec()]),
			5 => access_unit.extend([nal.to_vec(), vec![36 << 1, 1]]),
			6 => access_unit.extend([nal.to_vec(), vec![37 << 1, 1]]),
			7 => access_unit.extend([vec![36 << 1, 1], nal.to_vec()]),
			8 if is_slice => access_unit.extend(under_pps_15(nal)),
			_ => access_unit.push(nal.to_vec()),
		}
		if nalu.kind() == 34 {
			// So that the segments of step 8 have a PPS.
			access_unit.extend(under_pps_15(nal));
		}
	}
	account.decode(&access_unit);
	account.finish();
}

/// A copy of a PPS, or of a slice segment, of PPS 0 that is of PPS 15 instead, or `None` for others.
///
/// The code of 15 is a byte longer than that of 0, so what follows stays aligned.
#[cfg(feature = "decode")]
pub(crate) fn under_pps_15(nal: &[u8]) -> Option<Vec<u8>> {
	let [first, second, byte, rest @ ..] = nal else {
		return None;
	};
	// The flags before `slice_pic_parameter_set_id`.
	let flags = match first >> 1 & 63 {
		34 => 0,
		16..=23 => 2,
		0..=31 => 1,
		_ => return None,
	};
	if byte << flags & 0x80 == 0 {
		return None;
	}
	let byte = u32::from(*byte);
	let (before, after) = (byte >> (8 - flags) << (16 - flags), byte & (0x7f >> flags));
	let [_, _, high, low] = (before | 0b1_0000 << (7 - flags) | after).to_be_bytes();
	Some([&[*first, *second, high, low], rest].concat())
}

/// What becomes of each picture that a decoder takes: it comes out once, or is reported lost, never both, and is only missing without a
/// report if the stream itself hides it.
#[cfg(feature = "decode")]
#[derive(Default)]
struct Account {
	decoder: crate::Decoder,
	/// Reads the headers of the same units, to tell what the stream hides.
	parser: Option<Parser>,
	/// What each access unit was, by its tag.
	fates: Vec<Fate>,
}

#[cfg(feature = "decode")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
	/// It is in the decoder.
	Waiting,
	/// It is in the decoder, but the stream may hide it.
	Hidden,
	/// The whole unit failed, but maybe after its picture was complete.
	Failed,
	/// It is lost, or the unit has no picture.
	Gone,
	Output,
}

#[cfg(feature = "decode")]
impl Account {
	/// Gives the decoder an access unit.
	fn decode(&mut self, units: &[Vec<u8>]) {
		let parser = self.parser.get_or_insert_with(|| Parser::new(MAX_BYTES));
		let (mut hides, mut drops) = (false, false);
		for nal in units {
			let Ok(nalu) = crate::Nalu::new(nal, MAX_BYTES) else {
				continue;
			};
			if nalu.layer() != 0 {
				continue;
			}
			// A leading picture may be left out (8.1.3), and a CRA picture may drop those before it (C.5.2.2).
			hides |= matches!(nalu.kind(), 8 | 9);
			drops |= nalu.kind() == 21;
			if let Ok(crate::Unit::Slice { header, .. }) = parser.parse_unit(nalu, nal.len()) {
				hides |= !header.pic_output_flag;
				drops |= header.no_output_of_prior_pics_flag;
			}
		}

		let tag = self.fates.len() as u64;
		let bytes: Vec<u8> = units.iter().flat_map(|nal| [&[0, 0, 1], &nal[..]].concat()).collect();
		let fate = match self.decoder.decode_access_unit(&bytes, tag) {
			Ok(crate::AccessUnit { picture, lost }) => {
				assert!(
					picture || lost.is_none(),
					"an access unit lost a picture that it doesn't have"
				);
				match (picture && lost.is_none(), hides) {
					(true, false) => Fate::Waiting,
					(true, true) => Fate::Hidden,
					(false, _) => Fate::Gone,
				}
			}
			Err(_) => Fate::Failed,
		};
		self.fates.push(fate);
		self.receive();
		if drops {
			for fate in &mut self.fates[..tag as usize] {
				if *fate == Fate::Waiting {
					*fate = Fate::Hidden;
				}
			}
		}
	}

	fn receive(&mut self) {
		while let Some(picture) = self.decoder.next_picture() {
			let fate = &mut self.fates[picture.tag() as usize];
			assert!(
				!matches!(*fate, Fate::Gone | Fate::Output),
				"picture {} came out, but it was {fate:?}",
				picture.tag()
			);
			*fate = Fate::Output;
			let planes = picture.planes();
			for (plane, shift) in [(planes.y, 0), (planes.cb, 1), (planes.cr, 1)] {
				assert_eq!(plane.width, picture.width() >> shift);
				assert_eq!(plane.rows().count(), picture.height() >> shift);
			}
		}
	}

	/// Ends the stream, after which no picture is left.
	fn finish(mut self) {
		self.decoder.flush();
		self.receive();
		let missing = self.fates.iter().position(|fate| *fate == Fate::Waiting);
		assert_eq!(missing, None, "a picture neither came out nor was lost");
	}
}

/// How many bytes [`filter_kernels`] takes.
#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
pub(crate) const FILTER_BYTES: usize = 128 + 14;

/// Deblocks a 16-lane luma/chroma strip and offsets some samples with the shipped kernels, checking all against their scalar twins.
///
/// The first 128 bytes are the 8x16 strip samples (the first 48 also feed SAO), followed by four betas, four tcs, keep masks, band and offsets.
#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
pub(crate) fn filter_kernels(data: &[u8]) {
	use crate::decode::{deblock_chroma_strip, deblock_luma_strip, sao_samples, scalar};

	let Some((data, _)) = data.split_first_chunk::<FILTER_BYTES>() else {
		return;
	};
	let strip: [[u8; 16]; 8] = std::array::from_fn(|row| std::array::from_fn(|lane| data[16 * row + lane]));
	let betas: [u8; 4] = std::array::from_fn(|k| data[128 + k] % 65);
	let tcs: [u8; 4] = std::array::from_fn(|k| data[132 + k] % 25);
	let keep = data[136];
	let (keep_p, keep_q) = (keep & 0x0f, keep >> 4);
	let band = data[137];
	let offsets: [i8; 4] = std::array::from_fn(|k| data[138 + k] as i8);

	let (got_luma, changed) = deblock_luma_strip(strip, betas, tcs, keep_p, keep_q);
	let mut want_luma = strip;
	for k in 0..4 {
		if betas[k] == 0 || tcs[k] == 0 {
			continue;
		}
		let seg: [[u8; 4]; 8] = std::array::from_fn(|row| std::array::from_fn(|lane| strip[row][4 * k + lane]));
		let mut out = scalar::deblock_edge(seg, betas[k], tcs[k], false);
		if keep_p & (1 << k) != 0 {
			out[1..=3].copy_from_slice(&seg[1..=3]);
		}
		if keep_q & (1 << k) != 0 {
			out[4..=6].copy_from_slice(&seg[4..=6]);
		}
		for row in 0..8 {
			want_luma[row][4 * k..4 * k + 4].copy_from_slice(&out[row]);
		}
	}
	assert_eq!(
		got_luma, want_luma,
		"{strip:?}, betas {betas:?}, tcs {tcs:?}, keep ({keep_p:#x}, {keep_q:#x})"
	);
	assert!(changed <= 2);
	if changed == 0 {
		assert_eq!(got_luma, strip);
	} else if changed == 1 {
		assert_eq!(got_luma[1], strip[1]);
		assert_eq!(got_luma[6], strip[6]);
	}

	let chroma_in = [strip[2], strip[3], strip[4], strip[5]];
	let got_chroma = deblock_chroma_strip(chroma_in, tcs, keep_p, keep_q);
	let mut want_chroma = [chroma_in[1], chroma_in[2]];
	for k in 0..4 {
		if tcs[k] == 0 {
			continue;
		}
		let mut seg = [[0u8; 4]; 8];
		for r in 0..4 {
			seg[2 + r].copy_from_slice(&chroma_in[r][4 * k..4 * k + 4]);
		}
		let out = scalar::deblock_edge(seg, 0, tcs[k], true);
		if keep_p & (1 << k) == 0 {
			want_chroma[0][4 * k..4 * k + 4].copy_from_slice(&out[3]);
		}
		if keep_q & (1 << k) == 0 {
			want_chroma[1][4 * k..4 * k + 4].copy_from_slice(&out[4]);
		}
	}
	assert_eq!(
		got_chroma, want_chroma,
		"chroma {chroma_in:?}, tcs {tcs:?}, keep ({keep_p:#x}, {keep_q:#x})"
	);

	let [center, a, b] = std::array::from_fn(|row| std::array::from_fn(|lane| data[16 * row + lane]));
	for band in [None, Some(band % 32)] {
		assert_eq!(
			sao_samples(center, a, b, band, offsets),
			scalar::sao_samples(center, a, b, band, offsets),
			"{center:?}, {a:?}, {b:?}, band {band:?}, offsets {offsets:?}"
		);
	}
}

/// Predicts a block and adds a residual to it with the kernels, checking both against their scalar twins.
///
/// The first bytes choose the block, the next its neighbours and the rest its levels.
#[cfg(all(feature = "decode", any(test, mir2rs_test_sets)))]
pub(crate) fn intra_kernels(data: &[u8]) {
	use crate::ScalingLists;
	use crate::decode::{Coefficient, Factors, Kind, LINE, Residual, predict, scalar};

	let Some((&[size, mode, flags, qp, a, b, c, d, e], rest)) = data.split_first_chunk() else {
		return;
	};
	let log2_size = 2 + u32::from(size % 4);
	let (n, mode, qp) = (1 << log2_size, mode % 35, qp % 52);
	let (luma, strong, listed) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
	let available = u64::from_le_bytes([a, b, c, d, e, 0, 0, 0]);
	let mut line = [0; LINE];
	let (neighbours, levels) = rest.split_at(rest.len().min(LINE));
	line[..neighbours.len()].copy_from_slice(neighbours);

	// What surrounds the block must stay.
	let stride = n + 3;
	let mut samples = vec![7; stride * n];
	assert!(predict(
		&mut samples,
		stride,
		&line,
		available,
		log2_size,
		mode,
		luma,
		strong
	));
	let known: Vec<_> = (0..=4 * n)
		.map(|at| {
			// The corner is a unit of its own between the others.
			let unit = if at <= 2 * n { at / 4 } else { at.div_ceil(4) };
			(available >> unit & 1 != 0).then_some(line[at])
		})
		.collect();
	let mut expected = scalar::predict(&known, mode, luma, strong);
	let compare = |samples: &[u8], expected: &[u8], what: &str| {
		for (row, expected) in samples.chunks(stride).zip(expected.chunks(n)) {
			assert_eq!(
				&row[..n],
				expected,
				"{what} of {n}, mode {mode}, flags {flags}, qp {qp}"
			);
			assert_eq!(row[n..], [7; 3]);
		}
	};
	compare(&samples, &expected, "prediction");

	let kind = match flags >> 3 & 3 {
		1 if n == 4 => Kind::Sine,
		2 => Kind::Skip,
		3 => Kind::Bypass,
		_ => Kind::Cosine,
	};
	let matrix = usize::from(flags >> 5) % 6;
	let lists = ScalingLists::inferred();
	let factors = Factors::new(&lists);
	let mut residual = Residual::new();
	// A block before this one leaves nothing.
	residual.start(5);
	residual.set(33, 1000);
	residual.start(log2_size);
	let mut coefficients = vec![0; n * n];
	let mut coeffs = Vec::new();
	for level in levels.as_chunks::<4>().0 {
		let (x, y) = (usize::from(level[0]) % n, usize::from(level[1]) % n);
		let at = (y << 5 | x) as u16;
		let value = i16::from_le_bytes([level[2], level[3]]);
		coeffs.push(Coefficient { at, value });
		coefficients[y * n + x] = if kind == Kind::Bypass {
			value
		} else {
			let factor = if listed { factors.at(log2_size, matrix, at) } else { 16 };
			if listed {
				assert_eq!(factor, scalar::factor(&lists, n, matrix, x, y));
			}
			scalar::scaled(value, factor, qp, log2_size)
		};
	}
	residual.fill(&coeffs, listed.then_some(&factors), matrix, qp, kind == Kind::Bypass);
	residual.invert(kind);
	assert!(residual.add(&mut samples, stride));
	for (sample, residual) in expected.iter_mut().zip(scalar::residual(&coefficients, n, kind)) {
		*sample = (i32::from(*sample) + residual).clamp(0, 255) as u8;
	}
	compare(&samples, &expected, "residual");
}

#[cfg(test)]
mod tests {
	/// The fuzz body's checks hold over every fixture.
	#[test]
	fn fixtures() {
		for name in crate::tests::FIXTURES {
			super::stream(&crate::tests::fixture(name));
			#[cfg(feature = "decode")]
			super::decode(&crate::tests::fixture(name));
			#[cfg(feature = "decode")]
			super::decode_api(&crate::tests::fixture(name));
		}
	}

	/// Every picture is accounted for, wherever the access units are cut and whatever they miss.
	#[cfg(feature = "decode")]
	#[test]
	fn scrambled_access_units() {
		// SplitMix64.
		let mut state = 961_u64;
		let mut random = || {
			state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
			let mut it = state;
			it = (it ^ it >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			it = (it ^ it >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
			it ^ it >> 31
		};
		for name in crate::tests::FIXTURES {
			let data = crate::tests::fixture(name);
			for index in 0..100 {
				// The later scripts do less, so that more pictures are whole.
				let spread = 9 << (index % 4);
				let script: Vec<u8> = (0..64).map(|_| (random() % spread) as u8).collect();
				super::scrambled(&data, &script);
			}
		}
	}

	/// Those of whole streams are all predicted.
	#[cfg(feature = "decode")]
	#[test]
	fn fixtures_predict() {
		for name in [
			"main_64x64_bframes_10f.h265",
			"main_64x64_weightp_8f.h265",
			"main_200x130_wpp_slices_5f.h265",
		] {
			assert!(super::decode(&crate::tests::fixture(name)) > 10, "{name}");
		}
	}

	/// A key picture alone, small enough for Miri.
	#[cfg(feature = "decode")]
	#[test]
	fn one_key_picture() {
		let data = crate::tests::fixture("main_64x64_weightp_8f.h265");
		let mut units = crate::Units::new(&data);
		let mut stream = Vec::new();
		loop {
			let nalu = units.next(super::MAX_BYTES).unwrap().unwrap();
			// The encoder's long SEI says nothing of the picture.
			if nalu.kind() == 39 {
				continue;
			}
			stream.extend([0, 0, 1]);
			stream.extend(nalu.data());
			if nalu.is_slice() {
				break;
			}
		}
		super::decode(&stream);
	}

	/// Replays the inputs committed under `fuzz/regressions/`, so a crash the fuzzer
	/// found stays fixed on the stable toolchain.
	#[test]
	fn regressions() {
		regression("h265", super::stream);
		#[cfg(feature = "decode")]
		regression("h265_decode", |data| {
			super::decode(data);
		});
		#[cfg(feature = "decode")]
		regression("h265_kernels", |data| {
			use crate::decode::mc::check::Exact;
			super::kernels(data, &mut [Exact(Vec::new()), Exact(Vec::new())]);
		});
		#[cfg(feature = "decode")]
		regression("h265_decode_api", super::decode_api);
	}

	fn regression(target: &str, run: fn(&[u8])) {
		let dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
			.join("fuzz/regressions")
			.join(target);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			return;
		}
		for entry in std::fs::read_dir(&dir).expect("could not read the regression directory") {
			let path = entry.expect("could not read the regression directory").path();
			run(&std::fs::read(&path).expect("could not read a regression input"));
		}
	}
}
