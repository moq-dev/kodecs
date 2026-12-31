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

#[cfg(feature = "decode")]
pub use crate::decode::mc::check::Memory;

/// Compares the kernels with their scalar twins, with each of this CPU's vectors. The first byte of `data` picks between those of
/// intra prediction and residuals, of the loop filters, and of inter prediction, whose buffers are placed in `memory`.
#[cfg(feature = "decode")]
pub fn kernels<M: Memory>(data: &[u8], memory: &mut [M; 2]) {
	match data {
		[pick, rest @ ..] if pick & 3 == 2 => crate::decode::mc::each_vectors(|_| filter_kernels(rest)),
		[pick, rest @ ..] if pick & 1 == 0 => crate::decode::mc::each_vectors(|_| intra_kernels(rest)),
		[_, rest @ ..] => inter_kernels(rest, memory),
		[] => {}
	}
}

/// The first bytes of `data` pick a block, and the others are its samples.
#[cfg(feature = "decode")]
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

/// Gives the access units of an Annex B stream to the public decoder, which must neither panic nor output a picture that differs from its
/// size. The stream's tags come back at most once each.
#[cfg(feature = "decode")]
pub fn decode_api(data: &[u8]) {
	let mut decoder = crate::Decoder::new();
	let mut seen = std::collections::BTreeSet::new();
	let mut receive = |decoder: &mut crate::Decoder| {
		while let Some(picture) = decoder.next_picture() {
			assert!(seen.insert(picture.tag()), "a picture came out twice");
			let planes = picture.planes();
			for (plane, shift) in [(planes.y, 0), (planes.cb, 1), (planes.cr, 1)] {
				assert_eq!(plane.width, picture.width() >> shift);
				assert_eq!(plane.rows().count(), picture.height() >> shift);
			}
		}
	};
	let mut units = Units::new(data);
	let (mut access_unit, mut has_slice, mut tag) = (Vec::new(), false, 0);
	while let Ok(Some(nalu)) = units.next(MAX_BYTES) {
		let (starts, is_slice) = crate::au_boundary(nalu.data()).unwrap_or((false, false));
		if starts && has_slice {
			let _ = decoder.decode_access_unit(&access_unit, tag);
			receive(&mut decoder);
			access_unit.clear();
			has_slice = false;
			tag += 1;
		}
		has_slice |= is_slice;
		access_unit.extend([0, 0, 1]);
		access_unit.extend(nalu.data());
	}
	let _ = decoder.decode_access_unit(&access_unit, tag);
	receive(&mut decoder);
	decoder.flush();
	receive(&mut decoder);
}

/// How many bytes [`filter_kernels`] takes.
#[cfg(feature = "decode")]
pub(crate) const FILTER_BYTES: usize = 48 + 7;

/// Deblocks an edge and offsets some samples with the kernels, checking both against their scalar twins.
///
/// The first bytes are samples, and the others the limits and the offsets.
#[cfg(feature = "decode")]
pub(crate) fn filter_kernels(data: &[u8]) {
	use crate::decode::{deblock_edge, sao_samples, scalar};

	let Some((data, _)) = data.split_first_chunk::<FILTER_BYTES>() else {
		return;
	};
	let edge: [[u8; 4]; 8] = std::array::from_fn(|row| std::array::from_fn(|lane| data[4 * row + lane]));
	let [beta, tc, band, offsets @ ..] = std::array::from_fn::<_, 7, _>(|at| data[48 + at]);
	let (beta, tc) = (beta % 65, tc % 25);
	for chroma in [false, true] {
		assert_eq!(
			deblock_edge(edge, beta, tc, chroma),
			scalar::deblock_edge(edge, beta, tc, chroma),
			"{edge:?}, beta {beta}, tc {tc}, chroma {chroma}"
		);
	}
	let [center, a, b] = std::array::from_fn(|row| std::array::from_fn(|lane| data[16 * row + lane]));
	let offsets = offsets.map(|offset| offset as i8);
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
#[cfg(feature = "decode")]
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
	for level in levels.as_chunks::<4>().0 {
		let (x, y) = (usize::from(level[0]) % n, usize::from(level[1]) % n);
		let at = (y << 5 | x) as u16;
		let value = i16::from_le_bytes([level[2], level[3]]);
		coefficients[y * n + x] = if kind == Kind::Bypass {
			residual.set(at, value);
			value
		} else {
			let factor = if listed { factors.at(log2_size, matrix, at) } else { 16 };
			if listed {
				assert_eq!(factor, scalar::factor(&lists, n, matrix, x, y));
			}
			residual.scale(Coefficient { at, value }, factor, qp);
			scalar::scaled(value, factor, qp, log2_size)
		};
	}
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
