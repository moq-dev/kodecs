use super::copy_plane;

mod bounds;

#[test]
fn a_plane_copies_without_its_padding() {
	// Two rows of three bytes at offset 1, with a pitch of four.
	let src = [0, 1, 2, 3, 0, 4, 5, 6];
	let mut dst = [0; 6];
	copy_plane(&mut dst, &src, 1, 4, 3, 2).expect("the plane holds both rows");
	assert_eq!(dst, [1, 2, 3, 4, 5, 6]);
}

/// The driver picks the offset and pitch, so a plane past the address space is refused, not wrapped.
#[test]
fn a_plane_past_usize_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 8];
	for (offset, pitch) in [(usize::MAX, 4), (0, usize::MAX), (usize::MAX - 4, 2)] {
		copy_plane(&mut dst, &src, offset, pitch, 2, 4).expect_err("an overflowing plane must be refused");
	}
}

#[test]
fn a_plane_larger_than_its_destination_is_refused() {
	let src = [0; 64];
	let mut dst = [0; 7];
	copy_plane(&mut dst, &src, 0, 4, 2, 4).expect_err("eight bytes do not fit seven");
}

/// An access unit that bumps a picture out of the DPB and then fails hands that picture back
/// with its error, from both entry points, instead of queueing a surface for the next call.
#[test]
fn a_failed_access_unit_returns_the_pictures_due() {
	use crate::codec::Codec;
	use crate::decode::{probe, DecodeExportedError, Decoder};
	use crate::mock::{Mock, State};

	let path = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("../rattle/kodecs_h265/tests/data/main_64x64_bframes_10f.h265");
	let stream = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
	// The parameter sets and the IDR picture, an end of sequence that bumps it out of the DPB,
	// then a truncated SPS that fails to parse.
	let mut unit = stream[..3293].to_vec();
	unit.extend_from_slice(&[0, 0, 1, 0x4a, 0x01, 0, 0, 1, 0x42, 0x01, 0xff, 0xff, 0xff]);

	let (display, mock) = Mock::open(State::default());
	probe(&display, Codec::H265, None).expect("the fake decodes H.265");
	let mut decoder = Decoder::from_display(display, Codec::H265).unwrap();

	let failed = decoder.decode(&unit, 0).expect_err("a truncated SPS decodes");
	let timestamps: Vec<_> = failed.frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(timestamps, [0]);
	let alternate = format!("{failed:#}");
	assert!(alternate.starts_with("decode the stream: "), "{alternate}");
	// Through `?`, the cause stays reachable in the chain and prints once.
	let error = anyhow::Error::from(failed);
	assert_eq!(format!("{error:#}"), alternate);
	assert_eq!(error.to_string(), "decode the stream");
	assert!(error.chain().count() > 1, "the cause is missing from {error:#}");

	let failed = match decoder.decode_exported(&unit, 1) {
		Err(DecodeExportedError::Decode(failed)) => failed,
		other => panic!("a truncated SPS is a decode failure: {other:?}"),
	};
	let timestamps: Vec<_> = failed.frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(timestamps, [1]);
	drop(failed);

	assert!(decoder.flush().expect("the fake downloads").is_empty());
	drop(decoder);
	assert!(mock.state().terminated(), "the display outlived the decoder");
}

/// A named profile asks for the VA profile its streams open, and only for that one.
#[test]
fn a_probe_answers_for_one_profile() {
	use super::probe;
	use crate::mock::{Mock, State};
	use crate::{Codec, VAProfile};

	let every = [
		VAProfile::VAProfileH264ConstrainedBaseline,
		VAProfile::VAProfileH264Main,
		VAProfile::VAProfileH264High,
		VAProfile::VAProfileHEVCMain,
	];
	let cases = [
		(Codec::H264, &[66][..], VAProfile::VAProfileH264ConstrainedBaseline),
		(Codec::H264, &[77, 88], VAProfile::VAProfileH264Main),
		(Codec::H264, &[100], VAProfile::VAProfileH264High),
		(Codec::H265, &[1, 3], VAProfile::VAProfileHEVCMain),
	];
	for (codec, profiles, wanted) in cases {
		let (alone, _mock) = Mock::open(State {
			missing: every.into_iter().filter(|&other| other != wanted).collect(),
			..State::default()
		});
		let (without, _mock) = Mock::open(State {
			missing: vec![wanted],
			..State::default()
		});
		probe(&alone, codec, None).expect("one profile is enough to open the codec");
		for &profile in profiles {
			probe(&alone, codec, Some(profile)).unwrap_or_else(|e| panic!("{codec:?} {profile}: {e:#}"));
			let missing = probe(&without, codec, Some(profile)).expect_err("the driver lacks it");
			assert!(missing.to_string().contains(&profile.to_string()), "{missing:#}");
		}
	}

	let (display, _mock) = Mock::open(State::default());
	for (codec, profiles) in [(Codec::H264, [0, 110, 122, 244]), (Codec::H265, [0, 2, 4, 9])] {
		for profile in profiles {
			let refused = probe(&display, codec, Some(profile));
			assert!(refused.is_err(), "{codec:?} {profile} is not 8-bit 4:2:0 alone");
		}
	}
}

#[test]
fn av1_decode_is_refused_before_opening_a_device() {
	use crate::{
		mock::{Mock, State},
		Codec,
	};
	let (display, _mock) = Mock::open(State::default());
	let probe = super::probe(&display, Codec::Av1, None).unwrap_err();
	let open = super::Decoder::new(super::Config {
		codec: Codec::Av1,
		device: Some("/dev/null".into()),
	})
	.err()
	.expect("AV1 is encode-only");
	for error in [probe, open] {
		assert!(error.to_string().contains("AV1 decoding is not supported"), "{error:#}");
	}
}

// Slice data starts at the header's first padding bit.
fn append(unit: &mut Vec<u8>, padding: u8, bits: &str) {
	let mut free = u32::from(padding);
	for bit in bits.bytes() {
		if free == 0 {
			unit.push(0);
			free = 8;
		}
		free -= 1;
		*unit.last_mut().unwrap() |= (bit - b'0') << free;
	}
}

/// Writes H.264 pictures of one sequence, one slice each, that both decoders take.
struct Synthetic {
	sps: kodecs_h264::Sps,
	pps: kodecs_h264::Pps,
}

impl Synthetic {
	/// A Main profile sequence of `width` by 64 with two reference frames.
	fn new(width: u32, gaps: bool, order: kodecs_h264::PicOrderCnt) -> Self {
		use kodecs_h264::{Level, PpsBuilder, Profile, SpsBuilder};

		let mut sps = SpsBuilder::new(Profile::Main, Level::L3)
			.resolution(width, 64)
			.max_num_ref_frames(2)
			.pic_order_cnt(order)
			.build()
			.unwrap();
		sps.gaps_in_frame_num_allowed = gaps;
		let mut pps = PpsBuilder::new(&sps).build().unwrap();
		pps.weighted_pred = true;
		Self { sps, pps }
	}

	/// A reference picture's slice header, with one entry in each list its type has. Order counts,
	/// where the sequence sends them, run eight to a frame.
	fn header(&self, slice_type: kodecs_h264::SliceType, frame_num: u32) -> kodecs_h264::SliceHeader {
		use kodecs_h264::{Marking, PicOrderCnt, SliceHeader, SliceType, Weight, WeightTable};

		let explicit = slice_type == SliceType::P;
		SliceHeader {
			header_bit_size: 0,
			first_mb_in_slice: 0,
			slice_type_raw: slice_type as u8,
			slice_type,
			pps_id: self.pps.id,
			colour_plane_id: 0,
			frame_num,
			field_pic: false,
			bottom_field: false,
			idr_pic_id: None,
			pic_order_cnt_lsb: match self.sps.pic_order_cnt {
				PicOrderCnt::Lsb { log2_max_lsb } => (8 * frame_num) % (1 << log2_max_lsb),
				_ => 0,
			},
			delta_pic_order_cnt_bottom: 0,
			delta_pic_order_cnt: [0; 2],
			redundant_pic_cnt: 0,
			direct_spatial_mv_pred: false,
			num_ref_idx_l0_active: u8::from(slice_type != SliceType::I),
			num_ref_idx_l1_active: u8::from(slice_type == SliceType::B),
			modification_l0: None,
			modification_l1: None,
			weights: explicit.then(|| WeightTable {
				luma_log2_denom: 0,
				chroma_log2_denom: 0,
				l0: vec![Weight {
					luma_weight: 1,
					luma_offset: 0,
					chroma_weight: [1; 2],
					chroma_offset: [0; 2],
				}],
				l1: Vec::new(),
			}),
			marking: Some(Marking::Sliding),
			cabac_init_idc: 0,
			slice_qp: self.pps.pic_init_qp,
			sp_for_switch: false,
			slice_qs: 0,
			disable_deblocking_filter_idc: 0,
			slice_alpha_c0_offset_div2: 0,
			slice_beta_offset_div2: 0,
		}
	}

	/// The parameter sets, as an access unit of their own.
	fn parameter_sets(&self) -> Vec<u8> {
		let mut unit = Vec::new();
		self.sps.write(3, &mut unit).unwrap();
		self.pps.write(3, &mut unit).unwrap();
		unit
	}

	/// The access unit of `header`: I_PCM of luma 50 for an I slice, which the parameter sets
	/// lead, and otherwise every macroblock skipped.
	fn unit(&self, header: &kodecs_h264::SliceHeader, ref_idc: u8) -> Vec<u8> {
		use kodecs_h264::{NaluHeader, NaluType, SliceType};

		let mbs = self.sps.width_mbs * self.sps.height_mbs;
		let intra = header.slice_type == SliceType::I;
		let nal = NaluHeader {
			ref_idc,
			type_: match header.idr_pic_id {
				Some(_) => NaluType::SliceIdr,
				None => NaluType::Slice,
			},
		};
		let mut unit = if intra { self.parameter_sets() } else { Vec::new() };
		let padding = header.write(nal, &self.sps, &self.pps, &mut unit).unwrap();
		if intra {
			// Each macroblock's mb_type is ue(25), I_PCM, then zeros up to a whole byte.
			append(&mut unit, padding, "000011010");
			unit.extend([50; 256]);
			unit.extend([128; 128]);
			for _ in 1..mbs {
				unit.extend([0x0d, 0]);
				unit.extend([50; 256]);
				unit.extend([128; 128]);
			}
			unit.push(0x80);
		} else {
			// An mb_skip_run of ue(mbs), every macroblock, then the stop bit.
			let code = format!("{:b}", mbs + 1);
			append(&mut unit, padding, &format!("{}{code}1", "0".repeat(code.len() - 1)));
		}
		unit
	}

	fn idr(&self) -> Vec<u8> {
		let mut header = self.header(kodecs_h264::SliceType::I, 0);
		header.idr_pic_id = Some(0);
		header.marking = Some(kodecs_h264::Marking::Idr(false, false));
		self.unit(&header, 3)
	}

	/// A reference picture predicting from the first entry of its lists.
	fn inter(&self, slice_type: kodecs_h264::SliceType, frame_num: u32) -> Vec<u8> {
		self.unit(&self.header(slice_type, frame_num), 3)
	}
}

/// A 64x64 stream whose third picture follows a `frame_num` gap without being a reference, and
/// each picture's luma, which tells which picture it predicts from.
///
/// The first picture is I_PCM, and each later one copies one reference plus an offset:
///
/// | picture | `frame_num` | reference | predicts from |
/// | --- | --- | --- | --- |
/// | 0 | 0 | yes | |
/// | 1 | 1 | yes | 0 |
/// | 2 | 3 | no | 1 |
/// | 3 | 3 | yes | 1 |
/// | 4 | 4 | yes | 3 |
fn gap_before_a_non_reference() -> [(Vec<u8>, u8); 5] {
	use kodecs_h264::{Modification, PicOrderCnt, SliceType};

	// Two references: inventing picture 2 a second time evicts picture 1.
	let stream = Synthetic::new(64, true, PicOrderCnt::Decode);
	let slice = |frame_num: u32, ref_idc: u8, from: Option<u32>, luma_offset: i32| {
		let mut header = stream.header(SliceType::P, frame_num);
		// abs_diff_pic_num_minus1, back from this picture's number.
		header.modification_l0 = from.map(|from| {
			vec![Modification {
				idc: 0,
				value: frame_num - from - 1,
			}]
		});
		header.weights.as_mut().unwrap().l0[0].luma_offset = luma_offset;
		if ref_idc == 0 {
			header.marking = None;
		}
		stream.unit(&header, ref_idc)
	};
	[
		(stream.idr(), 50),
		(slice(1, 3, None, 8), 58),
		(slice(3, 0, Some(1), 16), 74),
		(slice(3, 3, Some(1), 32), 90),
		(slice(4, 3, None, 1), 91),
	]
}

/// Decodes [`gap_before_a_non_reference`], returning every picture.
fn decode_gap(mut decoder: super::Decoder) -> Vec<super::Frame> {
	let mut frames = Vec::new();
	for (index, (unit, _)) in gap_before_a_non_reference().iter().enumerate() {
		frames.extend(
			decoder
				.decode(unit, index as u64)
				.unwrap_or_else(|err| panic!("picture {index}: {err:#}")),
		);
	}
	frames.extend(decoder.flush().expect("flush the decoder"));
	let timestamps: Vec<_> = frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(timestamps, [0, 1, 2, 3, 4]);
	frames
}

/// A gap's missing frames are invented once, even when the picture after it is not a reference:
/// inventing them again for the next picture would evict the one it predicts from.
#[test]
fn a_frame_num_gap_before_a_non_reference_is_filled_once() {
	use crate::codec::Codec;
	use crate::mock::{Mock, State};

	// The stream is valid, and predicts from the pictures it is documented to.
	let mut software = kodecs_h264::Decoder::new();
	let mut lumas = Vec::new();
	for (unit, _) in &gap_before_a_non_reference() {
		let mut rest = &unit[..];
		while let Some(nal) = kodecs_h264::split_annex_b(&mut rest, unit.len()).unwrap() {
			if !nal.is_empty() {
				software.unit(0).finish_with(nal).unwrap();
			}
		}
		while let Some(picture) = software.next_picture() {
			lumas.push(picture.plane(0).data[0]);
		}
	}
	software.flush().unwrap();
	while let Some(picture) = software.next_picture() {
		lumas.push(picture.plane(0).data[0]);
	}
	assert_eq!(lumas, gap_before_a_non_reference().map(|(_, luma)| luma));

	let (display, _mock) = Mock::open(State::default());
	decode_gap(super::Decoder::from_display(display, Codec::H264).unwrap());
}

#[test]
#[ignore = "requires a VA-API render node"]
fn a_frame_num_gap_keeps_the_references_after_it() {
	let mut config = super::Config::new();
	config.device = Some(crate::testing::device());
	let frames = decode_gap(super::Decoder::new(config).expect("open a VA-API H.264 decoder"));
	for (frame, (_, luma)) in frames.iter().zip(gap_before_a_non_reference()) {
		let (pixels, _) = frame.data.split_at((frame.width * frame.height) as usize);
		assert!(pixels.iter().all(|&pixel| pixel == luma), "picture {}", frame.timestamp);
	}
}

/// Length-prefixed input holds no start code, so each codec refuses it rather than decoding it to
/// nothing, while an empty unit still decodes to nothing.
#[test]
fn an_access_unit_without_a_start_code_is_an_error() {
	use crate::codec::Codec;
	use crate::mock::{Mock, State};

	for (codec, unit) in [
		(Codec::H264, [0, 0, 0, 4, 0x65, 0x88, 0x84, 0x21]),
		(Codec::H265, [0, 0, 0, 4, 0x26, 0x01, 0xaf, 0x09]),
	] {
		let (display, _mock) = Mock::open(State::default());
		let mut decoder = super::Decoder::from_display(display, codec).unwrap();
		let failed = decoder.decode(&unit, 0).expect_err("length-prefixed input decodes");
		assert!(failed.error.to_string().contains("start code"), "{failed:#}");
		decoder
			.decode_exported(&unit, 1)
			.expect_err("length-prefixed input decodes");
		assert!(decoder.decode(&[], 2).expect("an empty unit").is_empty());
	}
}

/// A picture that does not download is the only one lost: the others of the call come back with the
/// error, from a decode and from a flush, and nothing stays queued behind it.
#[test]
fn a_failed_download_loses_only_its_picture() {
	use super::export;
	use crate::codec::Codec;
	use crate::mock::{Mock, State};

	let units = gap_before_a_non_reference();
	let timestamps = |frames: &[super::Frame]| frames.iter().map(|frame| frame.timestamp).collect::<Vec<_>>();
	// Decodes three pictures without taking them, the second of which will not sync.
	let queued = || {
		let (display, mock) = Mock::open(State::default());
		let mut decoder = super::Decoder::from_display(display, Codec::H264).unwrap();
		for (index, (unit, _)) in units[..3].iter().enumerate() {
			decoder.submit(unit, index as u64).unwrap();
		}
		decoder.reset();
		let handles: Vec<_> = decoder.ready().clone();
		assert_eq!(handles.len(), 3);
		mock.state().undecodable = vec![export(&handles[1]).expect("export").surface_id()];
		(decoder, mock)
	};

	let (mut decoder, _mock) = queued();
	let failed = decoder.flush().expect_err("the second picture downloads");
	assert_eq!(timestamps(&failed.frames), [0, 2]);
	assert!(format!("{failed:#}").contains("timestamp 1"), "{failed:#}");
	assert!(decoder.flush().expect("nothing is left queued").is_empty());

	let (mut decoder, _mock) = queued();
	let failed = decoder
		.decode(&units[0].0, 3)
		.expect_err("the second picture downloads");
	assert_eq!(timestamps(&failed.frames), [0, 2, 3]);
	assert!(
		decoder.decode(&units[1].0, 4).is_ok(),
		"a lost picture blocks later ones"
	);

	// An access unit that fails as well names both failures.
	let (mut decoder, _mock) = queued();
	let failed = decoder.decode(b"no start code", 3).expect_err("no picture in it");
	assert_eq!(timestamps(&failed.frames), [0, 2]);
	let message = format!("{failed:#}");
	assert!(
		message.contains("timestamp 1") && message.contains("start code"),
		"{message}"
	);
}

/// The frame lends its descriptors, so the surface they name stays out of the pool until it drops.
#[test]
fn an_exported_frame_lends_its_layout() {
	use crate::codec::Codec;
	use crate::mock::{Mock, State};

	let (display, _mock) = Mock::open(State::default());
	let mut decoder = super::Decoder::from_display(display, Codec::H264).unwrap();
	let mut frames = decoder.decode_exported(&gap_before_a_non_reference()[0].0, 0).unwrap();
	frames.extend(decoder.flush_exported().unwrap());
	let [frame] = &frames[..] else {
		panic!("one picture: {frames:?}");
	};
	let objects: Vec<_> = frame.objects().collect();
	let [layer] = frame.layers() else {
		panic!("one composed layer");
	};
	assert_eq!(objects.len(), 1);
	assert_eq!((layer.num_planes, layer.offset[1]), (2, 64 * 64));
	objects[0].try_clone_fd().expect("duplicate the descriptor");
}

#[test]
fn successive_modifications_keep_a_short_list_short() {
	use super::{Dpb, PictureData, Reference, H264};

	let mut dpb = Dpb::default();
	dpb.set_limits(3, 0);
	for num in 0..3 {
		let mut pic = PictureData::default();
		pic.pic_num = num;
		pic.set_reference(Reference::ShortTerm);
		dpb.store_picture(pic, None).unwrap();
	}
	let [a, b, c] = &dpb.entries()[..] else { unreachable!() };
	let mut list = vec![a, b];
	let mut index = 0;
	H264::insert_modification(&mut list, b, 3, &mut index, |pic| pic.pic_num != 1);
	assert_eq!(list.iter().map(|e| e.pic.pic_num).collect::<Vec<_>>(), [1, 0]);

	let mut list = vec![a, b, c];
	let mut index = 0;
	for entry in [c, b] {
		H264::insert_modification(&mut list, entry, 4, &mut index, |pic| pic.pic_num != entry.pic.pic_num);
	}
	assert_eq!(list.iter().map(|e| e.pic.pic_num).collect::<Vec<_>>(), [2, 1, 0]);
}

#[test]
fn a_modification_cannot_name_a_frame_num_gap() {
	use super::{Modification, PictureData, H264};
	use crate::mock::{Mock, State};

	let (display, _mock) = Mock::open(State::default());
	let mut decoder = H264::new(display);
	decoder.dpb.set_limits(2, 0);
	decoder
		.dpb
		.store_picture(PictureData::new_non_existing(1), None)
		.unwrap();
	let mut pic = PictureData::default();
	pic.pic_num = 2;
	let mut list = Vec::new();
	let modification = Modification { idc: 0, value: 0 };
	let error = decoder
		.short_term_modification(&pic, &mut list, 1, 16, 0, &modification, &mut 2, &mut 0)
		.unwrap_err();
	assert!(error.to_string().contains("non-existing"), "{error}");
	assert!(list.is_empty());
}

/// Read the software decoder's private DPB through prediction. The first sample identifies
/// the reference, and predicting from an empty slot returns Error::Reference.
#[test]
#[cfg_attr(
	all(miri, target_arch = "aarch64"),
	ignore = "runs kodecs-h264's NEON kernels, whose intrinsics Miri lacks"
)]
fn a_short_modified_list_matches_the_software_decoder() {
	use super::{Modification, PictureData, Unit, H264};
	use crate::mock::{Mock, State};

	let units = gap_before_a_non_reference();
	let (display, _mock) = Mock::open(State::default());
	let mut decoder = H264::new(display);
	for (unit, luma) in &units[..2] {
		decoder.submit(unit, u64::from(*luma)).unwrap();
	}
	let Unit::Slice {
		mut header,
		nal,
		sps,
		pps,
	} = decoder.parser.next(&mut &units[2].0[..]).unwrap().unwrap()
	else {
		panic!("expected a P slice");
	};
	// Use both real frames, moving frame 0 ahead of 1, with a spare active slot.
	header.frame_num = 2;
	header.num_ref_idx_l0_active = 3;
	header.modification_l0 = Some(vec![Modification { idc: 0, value: 1 }]);
	let weights = &mut header.weights.as_mut().unwrap().l0;
	weights[0].luma_offset = 0;
	weights.resize(3, weights[0]);
	let pic = PictureData::new_from_slice(&header, nal, &sps.pic_order_cnt);
	decoder.dpb.update_pic_nums(2, 16);
	let lists = decoder.dpb.build_ref_pic_lists(&pic, &sps);
	let (list, _) = decoder.create_ref_pic_lists(&pic, &header, &sps, &lists).unwrap();

	for (i, index_bits) in ["1", "010", "011"].into_iter().enumerate() {
		let mut unit = Vec::new();
		let padding = header.write(nal, &sps, &pps, &mut unit).unwrap();
		// No skips, P_L0_16x16, ref_idx_l0, zero motion and residual, 15 skips, stop bit.
		append(&mut unit, padding, &format!("11{index_bits}1110000100001"));
		let mut software = kodecs_h264::Decoder::new();
		for bytes in [&units[0].0, &units[1].0, &unit] {
			let mut rest = &bytes[..];
			while let Some(nal) = kodecs_h264::split_annex_b(&mut rest, bytes.len()).unwrap() {
				let result = software.unit(0).finish_with(nal);
				if i == 2 && bytes == &unit {
					assert_eq!(result.unwrap_err(), kodecs_h264::Error::Reference);
					assert!(list.get(i).is_none());
				} else {
					result.unwrap();
				}
			}
		}
		if i < 2 {
			software.flush().unwrap();
			let mut luma = Vec::new();
			while let Some(frame) = software.next_picture() {
				luma.push(frame.plane(0).data[0]);
			}
			assert_eq!(list[i].reference.as_ref().unwrap().timestamp, u64::from(luma[2]));
		}
	}
}

#[test]
fn reset_forgets_the_previous_streams_reorder_shortfall() {
	use super::{PictureData, H264};
	use crate::mock::{Mock, State};

	let (display, _mock) = Mock::open(State::default());
	let mut decoder = H264::new(display);
	let sps = kodecs_h264::SpsBuilder::new(kodecs_h264::Profile::Main, kodecs_h264::Level::L3)
		.resolution(64, 64)
		.pic_order_cnt(kodecs_h264::PicOrderCnt::Decode)
		.build()
		.unwrap();
	let finish = |decoder: &mut H264, poc| {
		decoder.apply_sps(&sps).unwrap();
		let handle = decoder.sequence.as_ref().unwrap().handle(poc).unwrap();
		let mut pic = PictureData::default();
		pic.pic_order_cnt = poc as i32;
		decoder.dpb.finish_picture(pic, handle, &mut decoder.ready).unwrap();
	};
	finish(&mut decoder, 4);
	finish(&mut decoder, 2);
	assert_eq!(decoder.ready.len(), 1);
	decoder.drain();
	finish(&mut decoder, 0);
	assert_eq!(decoder.ready.len(), 2, "a repeated SPS keeps the extra delay");
	decoder.reset();
	assert_eq!(decoder.ready.len(), 3);
	finish(&mut decoder, 0);
	assert_eq!(decoder.ready.len(), 4, "the new stream outputs immediately");
}
/// A second thread cannot start another mapping while the first is copying pixels.
#[test]
fn downloads_share_one_mapping_at_a_time() {
	use crate::codec::Codec;
	use crate::mock::{Mock, State};
	use std::sync::{mpsc, TryLockError};

	let (display, mock) = Mock::open(State::default());
	let mut decoder = super::Decoder::from_display(display, Codec::H264).unwrap();
	let mut frames = decoder.decode_exported(&gap_before_a_non_reference()[0].0, 42).unwrap();
	frames.extend(decoder.flush_exported().unwrap());
	let [frame] = &frames[..] else {
		panic!("one picture: {frames:?}");
	};

	std::thread::scope(|scope| {
		let (mapped, wait_mapped) = mpsc::channel();
		let (resume, wait_resume) = mpsc::channel();
		mock.state().on_map = Some(Box::new(move || {
			mapped.send(()).unwrap();
			wait_resume.recv().unwrap();
		}));
		let first = scope.spawn(|| frame.download().unwrap());
		wait_mapped.recv().unwrap();
		// Probe while the driver holds the first mapping. No scheduler timing is needed.
		let busy = matches!(frame.surface.download_lock.try_lock(), Err(TryLockError::WouldBlock));
		resume.send(()).unwrap();
		let second = frame.download().unwrap();
		assert!(busy);
		assert_eq!(second.timestamp, 42);
		assert_eq!(first.join().unwrap().data, second.data);
	});
}
