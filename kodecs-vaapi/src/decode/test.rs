use super::copy_plane;

pub(super) mod bounds;

#[test]
fn a_plane_copies_without_its_padding() {
	// Two rows of three bytes at offset 1, with a pitch of four.
	let src = [0, 1, 2, 3, 0, 4, 5, 6];
	let mut dst = Vec::with_capacity(6);
	copy_plane(&mut dst, &src, 1, 4, 3, 2).expect("the plane holds both rows");
	assert_eq!(dst, [1, 2, 3, 4, 5, 6]);
}

/// The driver picks the offset and pitch, so a plane past the address space is refused, not wrapped.
#[test]
fn a_plane_past_usize_is_refused() {
	let src = [0; 64];
	let mut dst = Vec::with_capacity(8);
	for (offset, pitch) in [(usize::MAX, 4), (0, usize::MAX), (usize::MAX - 4, 2)] {
		copy_plane(&mut dst, &src, offset, pitch, 2, 4).expect_err("an overflowing plane must be refused");
	}
}

#[test]
fn a_plane_larger_than_its_destination_is_refused() {
	let src = [0; 64];
	let mut dst = Vec::with_capacity(7);
	copy_plane(&mut dst, &src, 0, 4, 2, 4).expect_err("eight bytes do not fit seven");
}

/// A chroma row or half a UV pair would be lost, so nothing reaches the output buffer.
#[test]
fn packing_refuses_an_empty_or_odd_size() {
	use crate::mock::{Mock, State};
	use crate::testing::surface_with;
	use crate::{VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, image::Image};

	let (display, _mock) = Mock::open(State::default());
	let surface = surface_with(&display, VA_FOURCC_NV12, VA_RT_FORMAT_YUV420, (64, 64), |_, _| {});
	// Safe because nothing else writes the surface while the image lives.
	let image = unsafe { Image::derive_from(&surface, (64, 64)) }.unwrap();
	let mut out = vec![9; 3];
	for size in [(0, 64), (64, 0), (0, 0), (63, 64), (64, 63), (1, 1)] {
		super::pack_nv12(&image, size, &mut out).expect_err("4:2:0 needs nonzero even dimensions");
		assert_eq!(out, [9; 3], "{size:?} touched the output");
	}
	super::pack_nv12(&image, (62, 2), &mut out).unwrap();
	assert_eq!(out.len(), 62 * 2 * 3 / 2);
}

/// An error must preserve pictures that came due before the bad parameter set.
#[test]
fn a_failed_access_unit_returns_the_pictures_due() {
	use crate::codec::Codec;
	use crate::decode::{DecodeErrorKind, Decoder, probe};
	use crate::mock::{Mock, State};

	let path = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("tests/data/h265/main_64x64_bframes_10f.h265");
	let stream = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
	// The parameter sets and the IDR picture, an end of sequence that bumps it out of the DPB,
	// then a truncated SPS that fails to parse.
	let mut unit = stream[..3293].to_vec();
	unit.extend_from_slice(&[0, 0, 1, 0x4a, 0x01, 0, 0, 1, 0x42, 0x01, 0xff, 0xff, 0xff]);

	let (display, mock) = Mock::open(State::default());
	probe(&display, Codec::H265, None).expect("the fake decodes H.265");
	let mut decoder = Decoder::from_display(display, Codec::H265).unwrap();

	let failed = decoder.submit(&unit, 0).expect_err("a truncated SPS decodes");
	assert_eq!(failed.kind, DecodeErrorKind::Malformed);
	let alternate = format!("{failed:#}");
	assert!(alternate.starts_with("decode the stream: "), "{alternate}");
	assert!(alternate.contains("H.265"));
	assert!(crate::testing::causes(&failed).any(|cause| cause.is::<kodecs_h265::ParseError>()));
	assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
	decoder.submit(&unit, 1).expect_err("bad SPS");
	assert_eq!(decoder.receive_exported().unwrap().unwrap().timestamp, 1);
	assert!(decoder.flush_frames().unwrap().is_empty());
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
		Codec,
		mock::{Mock, State},
	};
	let (display, _mock) = Mock::open(State::default());
	let probe = super::probe(&display, Codec::Av1, None).unwrap_err();
	let open = super::Decoder::new(super::Config {
		codec: Codec::Av1,
		device: Some("/dev/null".into()),
		..super::Config::new()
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
	frames.extend(decoder.flush_frames().expect("flush the decoder"));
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
		let decoded = software.decode_access_unit(unit, 0).unwrap();
		assert_eq!((decoded.lost, decoded.abandoned), (None, None));
		while let Some(picture) = software.next_picture() {
			lumas.push(picture.planes().y.data[0]);
		}
	}
	assert_eq!(software.flush(), None);
	while let Some(picture) = software.next_picture() {
		lumas.push(picture.planes().y.data[0]);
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

/// An SVC or MVC extension's PPS names a subset SPS, which the base layer decodes without.
#[test]
fn an_extension_pps_costs_the_base_layer_nothing() {
	use crate::codec::Codec;
	use crate::mock::{Mock, State};

	let [(unit, _), ..] = gap_before_a_non_reference();
	let sps = kodecs_h264::SpsBuilder::new(kodecs_h264::Profile::Main, kodecs_h264::Level::L1)
		.id(1)
		.resolution(16, 16)
		.build()
		.unwrap();
	let pps = kodecs_h264::PpsBuilder::new(&sps).id(1).build().unwrap();
	let mut led = Vec::new();
	pps.write(3, &mut led).unwrap();
	led.extend(unit);

	let (display, _mock) = Mock::open(State::default());
	let mut decoder = super::Decoder::from_display(display, Codec::H264).unwrap();
	let mut frames = decoder.decode(&led, 0).unwrap();
	// A P slice at macroblock 0 naming that PPS.
	let refused = decoder
		.decode(&[0, 0, 0, 1, 0x01, 0b1001_1001, 0b0100_0000], 1)
		.unwrap_err();
	assert_eq!(refused.kind, super::DecodeErrorKind::MissingReference);
	frames.extend(decoder.flush_frames().unwrap());
	assert_eq!(frames.len(), 1);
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
		assert!(format!("{failed:#}").contains("start code"), "{failed:#}");
		decoder
			.decode_exported(&unit, 1)
			.expect_err("length-prefixed input decodes");
		assert!(decoder.decode(&[], 2).expect("an empty unit").is_empty());
	}
}

/// Both receive paths report sync failure at consumption and leave the next picture available.
#[test]
fn a_failed_download_loses_only_its_picture() {
	use super::DecodeErrorKind;
	use crate::mock::{Mock, State};
	for export in [false, true] {
		let (display, mock) = Mock::open(State::default());
		let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
		decoder.bounds_mut().depth = 3.try_into().unwrap();
		for (index, (unit, _)) in gap_before_a_non_reference()[..3].iter().enumerate() {
			decoder.submit(unit, index as u64).unwrap();
		}
		decoder.flush();
		assert_eq!(decoder.ready().len(), 3);
		mock.state().undecodable = vec![decoder.ready()[1].surface.id()];
		let mut out = Vec::new();
		assert_eq!(decoder.receive(&mut out).unwrap().unwrap().timestamp, 0);
		let error = if export {
			decoder.receive_exported().unwrap_err()
		} else {
			decoder.receive(&mut out).unwrap_err()
		};
		assert!(matches!(error.kind, DecodeErrorKind::Driver(status) if status.is_decoding_error()));
		assert_eq!(decoder.receive(&mut out).unwrap().unwrap().timestamp, 2);
		assert!(decoder.receive_exported().unwrap().is_none());
	}
}

#[test]
fn a_decode_failure_disqualifies_the_reference() {
	use super::DecodeErrorKind;
	use crate::mock::{Mock, State};
	let (display, mock) = Mock::open(State::default());
	let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
	let stream = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode);
	decoder.submit(&stream.idr(), 0).unwrap();
	mock.state().undecodable = vec![decoder.ready()[0].surface.id()];
	let mut pixels = Vec::new();
	assert!(matches!(
		decoder.receive(&mut pixels).unwrap_err().kind,
		DecodeErrorKind::Driver(_)
	));
	mock.state().undecodable.clear();
	let inter = stream.inter(kodecs_h264::SliceType::P, 1);
	assert_eq!(
		decoder.submit(&inter, 1).unwrap_err().kind,
		DecodeErrorKind::MissingReference
	);
	decoder.submit(&stream.idr(), 2).unwrap();
	assert_eq!(decoder.receive(&mut pixels).unwrap().unwrap().timestamp, 2);
	decoder.submit(&inter, 3).unwrap();
	assert_eq!(decoder.receive(&mut pixels).unwrap().unwrap().timestamp, 3);
}

#[test]
fn leaks_busy_or_unqueryable_sync_poisoned_decoder() {
	use crate::mock::SurfaceStatus;
	use crate::mock::{Mock, State};
	for status in [SurfaceStatus::Busy, SurfaceStatus::QueryError] {
		let (display, mock) = Mock::open(State::default());
		let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
		let stream = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode);
		decoder.submit(&stream.idr(), 0).unwrap();
		let surface = decoder.ready()[0].surface.id();
		{
			let mut state = mock.state();
			state.fail_sync = vec![crate::VAEntrypoint::VAEntrypointVLD];
			state.surface_status.insert(surface, status);
		}
		assert!(decoder.receive(&mut Vec::new()).is_err());
		assert!(decoder.is_poisoned(), "{status:?} must poison the session");
		assert!(decoder.submit(&stream.idr(), 1).is_err());
		drop(decoder);
		assert!(!mock.state().terminated(), "poisoned handles suppress teardown");
	}
}

#[test]
fn a_try_receive_query_error_leaves_the_picture_queued() {
	use crate::mock::SurfaceStatus;
	use crate::mock::{Mock, State};
	let (display, mock) = Mock::open(State::default());
	let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
	let stream = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode);
	decoder.submit(&stream.idr(), 0).unwrap();
	let surface = decoder.ready()[0].surface.id();
	mock.state().surface_status.insert(surface, SurfaceStatus::QueryError);
	assert!(decoder.try_receive(&mut Vec::new()).is_err());
	assert_eq!(decoder.ready().len(), 1);
	mock.state().surface_status.remove(&surface);
	assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
}

/// A failed export keeps the synced picture for download and keeps backpressure.
#[test]
fn export_failure_keeps_the_picture_for_download() {
	use crate::mock::{Mock, State};
	let (display, mock) = Mock::open(State {
		fail_export: true,
		..State::default()
	});
	let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
	let unit = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode).idr();
	decoder.submit(&unit, 0).unwrap();
	assert_eq!(
		decoder.receive_exported().unwrap_err().kind,
		super::DecodeErrorKind::Surface
	);
	assert_eq!(
		decoder.submit(&unit, 1).unwrap_err().kind,
		super::DecodeErrorKind::QueueFull
	);
	assert_eq!(decoder.receive(&mut Vec::new()).unwrap().unwrap().timestamp, 0);
	assert_eq!(mock.state().syncs, 1);
	decoder.submit(&unit, 1).unwrap();
	drop(decoder);
	assert_eq!(mock.state().syncs, 2);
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
	assert_eq!(layer.drm_format, crate::dmabuf::Format::Nv12.drm_format());
	assert_eq!(layer.planes().len(), 2);
	let chroma = layer.planes().nth(1).unwrap();
	assert_eq!((chroma.object_index, chroma.offset, chroma.pitch), (0, 64 * 64, 64));
	objects[0].try_clone_fd().expect("duplicate the descriptor");
}

/// Read the software decoder's private DPB through prediction. The first sample identifies
/// the reference, and predicting from an empty slot returns Error::Reference.
#[test]
#[cfg_attr(
	all(miri, target_arch = "aarch64"),
	ignore = "runs kodecs-h264's NEON kernels, whose intrinsics Miri lacks"
)]
fn a_short_modified_list_matches_the_software_decoder() {
	use super::{H264, Unit};
	use crate::mock::{Mock, State};
	use kodecs_h264::Modification;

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
		..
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
	let [list, _] = decoder.dpb.lists(&header, 0).unwrap();

	for (i, index_bits) in ["1", "010", "011"].into_iter().enumerate() {
		let mut unit = Vec::new();
		let padding = header.write(nal, &sps, &pps, &mut unit).unwrap();
		// No skips, P_L0_16x16, ref_idx_l0, zero motion and residual, 15 skips, stop bit.
		append(&mut unit, padding, &format!("11{index_bits}1110000100001"));
		let mut software = kodecs_h264::Decoder::new();
		for bytes in [&units[0].0, &units[1].0, &unit] {
			let decoded = software.decode_access_unit(bytes, 0).unwrap();
			let refused = i == 2 && bytes == &unit;
			assert_eq!(decoded.lost, refused.then_some(kodecs_h264::Error::Reference));
		}
		if i < 2 {
			assert_eq!(software.flush(), None);
			let mut luma = Vec::new();
			while let Some(frame) = software.next_picture() {
				luma.push(frame.planes().y.data[0]);
			}
			let held = list[i].unwrap().handle.unwrap();
			assert_eq!(held.target.timestamp, u64::from(luma[2]));
		} else {
			assert!(list[i].is_none());
		}
	}
}

#[test]
fn reset_forgets_the_previous_streams_reorder_shortfall() {
	use super::{H264, Held};
	use crate::mock::{Mock, State};
	use kodecs_h264::dpb;

	let (display, _mock) = Mock::open(State::default());
	let mut decoder = H264::new(display);
	let sps = kodecs_h264::SpsBuilder::new(kodecs_h264::Profile::Main, kodecs_h264::Level::L3)
		.resolution(64, 64)
		.pic_order_cnt(kodecs_h264::PicOrderCnt::Decode)
		.build()
		.unwrap();
	let finish = |decoder: &mut H264, poc: i32| {
		decoder.apply_sps(&sps).unwrap();
		let handle = decoder.sequence.as_ref().unwrap().handle(0).unwrap();
		let picture = dpb::Picture {
			frame_num: 0,
			poc,
			mark: dpb::Mark::Unused,
		};
		let held = Held {
			target: handle,
			field_order_cnt: [poc; 2],
		};
		let mut out = Vec::new();
		decoder.dpb.store(picture, Some(held), &mut out).unwrap();
		decoder.output(out);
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
	use std::sync::{TryLockError, mpsc};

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

#[test]
fn a_small_dpb_reuses_an_entire_burst() {
	use crate::mock::{Mock, State};
	let (display, _mock) = Mock::open(State::default());
	let format = super::Format {
		codec: crate::Codec::H264,
		profile: crate::VAProfile::VAProfileH264Main,
		coded: (64, 64),
		visible: (64, 64),
		max_dpb_frames: 1,
	};
	let sequence = super::Sequence::new(&display, format, 8.try_into().unwrap()).unwrap();
	let _reference = sequence.handle(0).unwrap();
	for _ in 0..2 {
		let burst: Vec<_> = (1..=8).map(|i| sequence.handle(i).unwrap()).collect();
		drop(burst);
		assert_eq!(sequence.pool.allocated.get(), 9);
	}
}

#[test]
fn async_readback_pools_the_copy_and_syncs_once() {
	use crate::mock::{Mock, State};
	let (display, mock) = Mock::open(State {
		fail_derive: true,
		..State::default()
	});
	let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
	decoder.bounds_mut().depth = 3.try_into().unwrap();
	let stream = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode);
	decoder.submit(&stream.idr(), 0).unwrap();
	for index in 1..3 {
		decoder
			.submit(&stream.inter(kodecs_h264::SliceType::P, index), u64::from(index))
			.unwrap();
	}
	let mut out = vec![1; 64 * 64 * 3 / 2];
	let addr = out.as_ptr();
	mock.state().busy = true;
	assert!(decoder.try_receive(&mut out).unwrap().is_none());
	assert_eq!(out[0], 1);
	assert_eq!(mock.state().syncs, 0);
	mock.state().busy = false;
	assert_eq!(decoder.try_receive(&mut out).unwrap().unwrap().timestamp, 0);
	assert_eq!(decoder.receive(&mut out).unwrap().unwrap().timestamp, 1);
	assert_eq!(addr, out.as_ptr());
	assert_eq!(out, vec![0; 64 * 64 * 3 / 2]);
	let export = decoder.receive_exported().unwrap().unwrap();
	assert_eq!(export.timestamp, 2);
	drop(decoder);
	assert_eq!(export.download().unwrap().data, out);
	assert_eq!(mock.state().syncs, 3);
	assert_eq!(mock.state().created_images, 1);
	drop(export);
	assert!(mock.state().terminated());
}

#[test]
fn a_failed_entrypoint_query_is_a_driver_error() {
	let (display, _mock) = crate::mock::Mock::open(crate::mock::State {
		fail_entrypoints: true,
		..Default::default()
	});
	assert!(matches!(
		super::probe(&display, crate::Codec::H264, None),
		Err(super::Error::Driver(_))
	));
}

#[test]
fn depths_one_two_four_mid_queue_error_and_drop_sync() {
	use super::DecodeErrorKind;
	use crate::mock::{Mock, State};

	let stream = Synthetic::new(64, false, kodecs_h264::PicOrderCnt::Decode);
	for depth in [1usize, 2, 4] {
		for export in [false, true] {
			let (display, mock) = Mock::open(State::default());
			let mut decoder = super::Decoder::from_display(display, crate::Codec::H264).unwrap();
			decoder.bounds_mut().depth = depth.try_into().unwrap();
			for i in 0..depth {
				decoder.submit(&stream.idr(), i as u64).unwrap();
			}
			assert!(decoder.is_full());
			assert_eq!(
				decoder.submit(&stream.idr(), depth as u64).unwrap_err().kind,
				DecodeErrorKind::QueueFull
			);
			let bad = depth / 2;
			mock.state().undecodable = vec![decoder.ready()[bad].surface.id()];
			let mut out = Vec::new();
			for i in 0..depth {
				let res = if export {
					decoder.receive_exported().map(|f| f.map(|e| e.timestamp))
				} else {
					decoder.receive(&mut out).map(|f| f.map(|d| d.timestamp))
				};
				if i == bad {
					let err = res.unwrap_err();
					assert!(matches!(err.kind, DecodeErrorKind::Driver(s) if s.is_decoding_error()));
				} else {
					assert_eq!(res.unwrap(), Some(i as u64));
				}
			}
			assert!(decoder.receive(&mut out).unwrap().is_none());
			assert_eq!(mock.state().syncs, depth);
			// Drop with a full queue syncs every pending picture before teardown.
			for i in 0..depth {
				decoder.submit(&stream.idr(), (depth + i) as u64).unwrap();
			}
			assert!(decoder.is_full());
			drop(decoder);
			assert_eq!(mock.state().syncs, 2 * depth);
			assert!(mock.state().terminated());
		}
	}
}
