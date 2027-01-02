//! What needs no GPU: configuration, levels, and the syntax and references of each picture.

use crate::codec::{self, Coded, H264, H265, MAX_GOP, Planned, Stream};
use crate::fuzz::{self, TOOLS, core_tools};
use crate::{Codec, Color, Config, Error, FrameRate, Level, Matrix, Nv12Frame, Qp, RateControl, api};
use ash::vk::{self, native::*};
use std::mem::MaybeUninit;
use std::num::{NonZeroU32, NonZeroU64};

pub(crate) fn n(value: u32) -> NonZeroU32 {
	NonZeroU32::new(value).unwrap()
}

pub(crate) fn config(codec: Codec, width: u32, height: u32, fps: u32, bitrate: u64) -> Config {
	Config::new(
		codec,
		n(width),
		n(height),
		FrameRate::new(n(fps), n(1)),
		RateControl::cbr(NonZeroU64::new(bitrate).unwrap()),
	)
	.unwrap()
}

pub(crate) fn extent(width: u32, height: u32) -> vk::Extent2D {
	vk::Extent2D { width, height }
}

fn h264(config: &Config, coded: vk::Extent2D) -> H264 {
	let (level, _) = Level::lowest(config, coded, 18).unwrap();
	H264::new(config, coded, level, true).unwrap()
}

fn h265(config: &Config, coded: vk::Extent2D) -> H265 {
	let (level, _) = Level::lowest(config, coded, 12).unwrap();
	H265::new(config, coded, level, core_tools(TOOLS)).unwrap()
}

/// A 166x98 stream coded at 192x112, so cropped by more than a macroblock.
fn streams() -> [Stream; 2] {
	let coded = extent(192, 112);
	[
		Stream::H264(h264(&config(Codec::H264, 166, 98, 30, 500_000), coded)),
		Stream::H265(h265(&config(Codec::H265, 166, 98, 30, 500_000), coded)),
	]
}

#[test]
fn configurations_are_validated() {
	assert!(Qp::new(20, 19).is_err());
	assert!(Qp::new(0, 52).is_err());
	assert_eq!(Qp::new(7, 51).map(|qp| (qp.min(), qp.max())).unwrap(), (7, 51));
	let rate = FrameRate::new(n(30), n(1));
	let control = RateControl::cbr(NonZeroU64::new(1).unwrap());
	for (width, height) in [(3, 2), (2, 3)] {
		assert!(Config::new(Codec::H264, n(width), n(height), rate, control).is_err());
	}
	let valid = config(Codec::H264, 640, 480, 30, 1);
	assert!(valid.clone().with_gop(n(MAX_GOP)).validate().is_ok());
	assert!(valid.with_gop(n(MAX_GOP + 1)).validate().is_err());
}

#[test]
fn nv12_planes_must_hold_the_frame() {
	assert!(Nv12Frame::packed(&[0; 10], 4, 4).is_err());
	assert!(Nv12Frame::packed(&[0; 13], 3, 3).is_err());
	assert!(Nv12Frame::packed(&[], usize::MAX - 1, 2).is_err());
	let bytes = [0; 24];
	assert!(Nv12Frame::packed(&bytes, 4, 4).unwrap().validate(4, 4).is_ok());
	let frame = |y: usize, y_stride, uv: usize, uv_stride| Nv12Frame {
		y: &bytes[..y],
		y_stride,
		uv: &bytes[..uv],
		uv_stride,
	};
	// The last row needs no padding.
	assert!(frame(5 * 3 + 4, 5, 6 + 4, 6).validate(4, 4).is_ok());
	assert!(frame(5 * 3 + 3, 5, 6 + 4, 6).validate(4, 4).is_err());
	assert!(frame(5 * 3 + 4, 5, 6 + 3, 6).validate(4, 4).is_err());
	assert!(frame(16, 3, 8, 4).validate(4, 4).is_err());
	assert!(frame(16, 4, 8, usize::MAX).validate(4, 4).is_err());
}

#[test]
fn padding_repeats_the_last_column_and_row() {
	let y = [1, 2, 9, 3, 4, 9];
	let uv = [5, 6, 9];
	let frame = Nv12Frame {
		y: &y,
		y_stride: 3,
		uv: &uv,
		uv_stride: 3,
	};
	let mut out = [MaybeUninit::uninit(); 24];
	frame.copy_padded((2, 2), (4, 4), &mut out);
	// SAFETY: the copy initializes every byte.
	let out = out.map(|byte| unsafe { byte.assume_init() });
	assert_eq!(out[..16], [1, 2, 2, 2, 3, 4, 4, 4, 3, 4, 4, 4, 3, 4, 4, 4]);
	assert_eq!(out[16..], [5, 6, 5, 6, 5, 6, 5, 6]);
}

#[test]
fn padded_rows_ignore_stride_bytes_and_trailing_storage() {
	let frame = Nv12Frame {
		y: &[1, 2, 3, 4, 0, 5, 6, 7, 8, 0, 9, 10, 11, 12, 0, 13, 14, 15, 16],
		y_stride: 5,
		uv: &[17, 18, 19, 20, 0, 0, 21, 22, 23, 24, 0, 0, 25, 26, 27, 28],
		uv_stride: 6,
	};
	let mut out = [MaybeUninit::uninit(); 54];
	frame.copy_padded((4, 4), (6, 6), &mut out);
	// SAFETY: the copy initializes every byte.
	let out = out.map(|byte| unsafe { byte.assume_init() });
	assert_eq!(
		out[..24],
		[
			1, 2, 3, 4, 4, 4, 5, 6, 7, 8, 8, 8, 9, 10, 11, 12, 12, 12, 13, 14, 15, 16, 16, 16
		]
	);
	assert_eq!(out[24..36], [13, 14, 15, 16, 16, 16, 13, 14, 15, 16, 16, 16]);
	assert_eq!(
		out[36..],
		[17, 18, 19, 20, 19, 20, 21, 22, 23, 24, 23, 24, 21, 22, 23, 24, 23, 24]
	);
}

/// The answers worked by hand from H.264 Table A-1 and H.265 Tables A.8 and A.9.
#[test]
fn the_lowest_level_covers_size_rate_and_bitrate() {
	let lowest = |codec, width: u32, height: u32, fps, bitrate| {
		let coded = extent(width.next_multiple_of(16), height.next_multiple_of(16));
		Level::lowest(&config(codec, width, height, fps, bitrate), coded, u32::MAX)
			.map(|(level, _)| (level.idc, level.max_bitrate))
			.ok()
	};
	assert_eq!(lowest(Codec::H264, 1920, 1080, 30, 6_000_000), Some((40, 20_000_000)));
	assert_eq!(lowest(Codec::H264, 640, 360, 30, 1_000_000), Some((30, 10_000_000)));
	assert_eq!(lowest(Codec::H264, 1920, 1080, 60, 6_000_000), Some((42, 50_000_000)));
	// Bitrate alone raises it, as does one long side.
	assert_eq!(lowest(Codec::H264, 1920, 1080, 30, 30_000_000), Some((41, 50_000_000)));
	assert_eq!(lowest(Codec::H264, 4096, 64, 30, 1_000_000), Some((40, 20_000_000)));
	assert_eq!(lowest(Codec::H264, 8192, 8192, 120, 1), None);

	assert_eq!(lowest(Codec::H265, 1920, 1080, 30, 6_000_000), Some((120, 12_000_000)));
	assert_eq!(lowest(Codec::H265, 640, 360, 30, 1_000_000), Some((63, 3_000_000)));
	assert_eq!(lowest(Codec::H265, 3840, 2160, 30, 6_000_000), Some((150, 25_000_000)));
	assert_eq!(lowest(Codec::H265, 1920, 1080, 30, 15_000_000), Some((123, 20_000_000)));

	// A device topping out below what the stream needs refuses it.
	let config = config(Codec::H264, 1920, 1080, 60, 1);
	let max = StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_1;
	assert!(Level::lowest(&config, extent(1920, 1088), max).is_err());
	let (level, std) = Level::lowest(&config, extent(1920, 1088), max + 1).unwrap();
	assert_eq!(
		(level.idc, std),
		(42, StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_4_2)
	);
}

#[test]
fn shared_levels_handle_rate_boundaries_and_invalid_inputs() {
	use kodecs_h264::{Level, MainLevel as Avc};
	use kodecs_h265::MainLevel as Hevc;

	// Table A-1 allows 99 macroblocks at 15 fps, Table A.8 allows 36,864 samples at 15 fps.
	for (num, index) in [(15_000, 0), (15_001, 1)] {
		assert_eq!(Avc::lowest(176, 144, num, 1000, None, None).unwrap().index, index);
		assert_eq!(Hevc::lowest(256, 144, num, 1000, None, None).unwrap().index, index);
	}
	let avc = |bitrate, floor| Avc::lowest(16, 16, 1, 1, bitrate, floor).map(|it| it.level);
	let hevc = |bitrate, floor| Hevc::lowest(16, 16, 1, 1, bitrate, floor).map(|it| it.level_idc);
	assert_eq!(avc(Some(64_000), None), Some(Level::L1));
	assert_eq!(avc(Some(64_001), None), Some(Level::L1_1));
	assert_eq!(avc(None, Some(Level::L4_1)), Some(Level::L4_1));
	assert_eq!(hevc(Some(128_000), None), Some(30));
	assert_eq!(hevc(Some(128_001), None), Some(60));
	assert_eq!(hevc(None, Some(123)), Some(123));
	assert_eq!(avc(None, Some(Level::Unknown(255))), None);
	assert_eq!(hevc(None, Some(255)), None);
	assert_eq!(avc(Some(u64::MAX), None), None);
	assert_eq!(hevc(Some(u64::MAX), None), None);
	for (w, h, num, den) in [
		(0, 16, 30, 1),
		(16, 0, 30, 1),
		(16, 16, 0, 1),
		(16, 16, 30, 0),
		(u32::MAX, u32::MAX, u32::MAX, 1),
	] {
		assert_eq!(Avc::lowest(w, h, num, den, None, None), None);
		assert_eq!(Hevc::lowest(w, h, num, den, None, None), None);
	}
}

#[test]
fn conversion_rows_hit_the_nominal_range() {
	let apply = |color: Color, rgb: [f32; 3]| {
		color
			.coefficients()
			.map(|[r, g, b, offset]| (r * rgb[0] + g * rgb[1] + b * rgb[2] + offset).round() as i32)
	};
	for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
		for (full_range, black, white, low, high) in [(false, 16, 235, 16, 240), (true, 0, 255, 0, 255)] {
			let color = Color {
				matrix,
				full_range,
				..Color::BT709
			};
			assert_eq!(apply(color, [0.0; 3]), [black, 128, 128]);
			assert_eq!(apply(color, [255.0; 3]), [white, 128, 128]);
			// A primary drives its own difference to the end of the range, and its complement to the
			// other. Full range reaches 255.5, which the shader clamps.
			assert_eq!(apply(color, [0.0, 0.0, 255.0])[1].min(255), high);
			assert_eq!(apply(color, [255.0, 0.0, 0.0])[2].min(255), high);
			assert!(apply(color, [255.0, 255.0, 0.0])[1] <= low + 1);
		}
	}
	// Published BT.709 limited-range red.
	assert_eq!(apply(Color::BT709, [255.0, 0.0, 0.0]), [63, 102, 240]);
}

#[cfg(unix)]
#[test]
fn the_shader_is_spirv_1_3() {
	let words = crate::convert::rgb::words();
	assert_eq!(words[..2], [0x0723_0203, 0x0001_0300]);
}

#[cfg(target_os = "linux")]
#[test]
fn render_nodes_split_as_linux_does() {
	assert_eq!(crate::device::split_dev(0xe280), (226, 128));
	assert_eq!(
		crate::device::split_dev(0x1234_5678_9abc_def0),
		(0x1234_5cde, 0x6789_abf0)
	);
}

/// Pictures alternate between the two slots, each predicting from the last.
#[test]
fn pictures_chain_until_an_idr_restarts_them() {
	for mut stream in streams() {
		let step = if matches!(stream, Stream::H264(_)) { 2 } else { 1 };
		let mut last = None::<Coded>;
		let mut idr_pic_ids = Vec::new();
		for i in 0..12 {
			let idr = i == 0 || i == 5 || i == 6;
			let planned = stream.plan(idr).unwrap();
			let current = planned.current();
			let reference = planned.reference();
			assert_eq!(current.idr(), idr);
			assert_eq!(reference, last.filter(|_| !idr));
			assert!(current.slot < 2);
			if let Some(reference) = reference {
				assert_ne!(reference.slot, current.slot, "a picture would overwrite its reference");
				assert_eq!(current.number, reference.number + 1);
			}
			assert_eq!(current.poc, current.number as i32 * step);
			if let Planned::H264(ref h264_step) = planned {
				assert_eq!(h264_step.picture.frame_num, current.number);
				assert_eq!(h264_step.slice.has_idr_pic_id, idr);
				if h264_step.slice.has_idr_pic_id {
					idr_pic_ids.push(u32::from(h264_step.picture.idr_pic_id));
				}
			}
			last = Some(current);
			stream.commit(planned);
		}
		if matches!(stream, Stream::H264(_)) {
			assert_eq!(idr_pic_ids, [0, 1, 2]);
		}
	}
}

/// A picture that was planned but never submitted leaves no trace.
#[test]
fn an_abandoned_picture_changes_nothing() {
	for mut stream in streams() {
		let first_idr = stream.plan(true).unwrap();
		stream.commit(first_idr);
		let first = stream.plan(false).unwrap();
		let _abandoned = stream.plan(true).unwrap();
		let again = stream.plan(false).unwrap();
		assert_eq!(
			(first.current(), first.reference()),
			(again.current(), again.reference())
		);
	}
}

/// The longest GOP neither wraps a count nor loses its reference.
#[test]
#[cfg_attr(miri, ignore = "slow")]
fn the_longest_gop_never_wraps() {
	for mut stream in streams() {
		for number in 0..MAX_GOP {
			let planned = stream.plan(number == 0).unwrap();
			let current = planned.current();
			assert_eq!(current.number, number);
			match &planned {
				Planned::H264(step) => {
					assert_eq!(step.slice.pic_order_cnt_lsb, current.poc as u32);
				}
				Planned::H265(step) => {
					assert_eq!(i32::from(step.slice.pic_order_cnt_lsb), current.poc);
				}
			}
			stream.commit(planned);
		}
	}
}

#[test]
fn h264_sets_map_to_standard_video() {
	let config = Config {
		framerate: FrameRate::new(n(30_000), n(1_001)),
		..config(Codec::H264, 166, 98, 30, 500_000)
	}
	.with_color(Color {
		full_range: true,
		..Color::BT601
	});
	let level = StdVideoH264LevelIdc_STD_VIDEO_H264_LEVEL_IDC_1_3;
	let stream = h264(&config, extent(192, 112));
	stream
		.sets(level, |sps, pps| {
			assert_eq!(sps.profile_idc, StdVideoH264ProfileIdc_STD_VIDEO_H264_PROFILE_IDC_MAIN);
			assert_eq!(sps.level_idc, level);
			assert_eq!(
				(sps.pic_width_in_mbs_minus1, sps.pic_height_in_map_units_minus1),
				(11, 6)
			);
			assert_eq!(sps.log2_max_frame_num_minus4, 8);
			assert_eq!(sps.log2_max_pic_order_cnt_lsb_minus4, 9);
			assert_eq!(sps.max_num_ref_frames, 1);
			// Pairs of samples: 192 - 26 is 166, and 112 - 14 is 98.
			assert_eq!((sps.frame_crop_right_offset, sps.frame_crop_bottom_offset), (13, 7));
			assert_eq!((sps.frame_crop_left_offset, sps.frame_crop_top_offset), (0, 0));
			assert_eq!(sps.flags.frame_cropping_flag(), 1);
			assert_eq!(sps.flags.frame_mbs_only_flag(), 1);
			assert_eq!(sps.flags.direct_8x8_inference_flag(), 1);
			assert_eq!(sps.flags.vui_parameters_present_flag(), 1);
			// SAFETY: `sets` points it at a VUI that lives through this call.
			let vui = unsafe { &*sps.pSequenceParameterSetVui };
			assert_eq!(
				(
					vui.colour_primaries,
					vui.transfer_characteristics,
					vui.matrix_coefficients
				),
				(6, 1, 6)
			);
			assert_eq!(vui.flags.video_full_range_flag(), 1);
			assert_eq!((vui.num_units_in_tick, vui.time_scale), (1_001, 60_000));
			assert_eq!((vui.max_num_reorder_frames, vui.max_dec_frame_buffering), (0, 1));
			assert_eq!(pps.flags.entropy_coding_mode_flag(), 1);
			assert_eq!(pps.flags.deblocking_filter_control_present_flag(), 1);
			assert_eq!((pps.pic_init_qp_minus26, pps.weighted_bipred_idc), (0, 0));
		})
		.unwrap();

	// A picture coded at its visible size needs no crop.
	let whole = self::config(Codec::H264, 192, 112, 30, 500_000);
	h264(&whole, extent(192, 112))
		.sets(level, |sps, _| {
			assert_eq!(sps.flags.frame_cropping_flag(), 0);
			assert_eq!(sps.frame_crop_right_offset, 0);
		})
		.unwrap();
}

#[test]
fn h265_sets_map_to_standard_video() {
	let config = Config {
		framerate: FrameRate::new(n(30_000), n(1_001)),
		..config(Codec::H265, 166, 98, 30, 500_000)
	};
	let level = StdVideoH265LevelIdc_STD_VIDEO_H265_LEVEL_IDC_2_0;
	h265(&config, extent(192, 112)).sets(level, |vps, sps, pps| {
		// SAFETY: `sets` points these at structures that live through this call.
		let (profile, buffering, vui) = unsafe {
			(
				&*sps.pProfileTierLevel,
				&*sps.pDecPicBufMgr,
				&*sps.pSequenceParameterSetVui,
			)
		};
		assert_eq!(
			profile.general_profile_idc,
			StdVideoH265ProfileIdc_STD_VIDEO_H265_PROFILE_IDC_MAIN
		);
		assert_eq!(profile.general_level_idc, level);
		assert_eq!(profile.flags.general_tier_flag(), 0);
		assert_eq!(profile.flags.general_progressive_source_flag(), 1);
		assert_eq!(profile.flags.general_frame_only_constraint_flag(), 1);
		assert_eq!(buffering.max_dec_pic_buffering_minus1[0], 1);
		assert_eq!(buffering.max_num_reorder_pics[0], 0);
		assert_eq!(
			(sps.pic_width_in_luma_samples, sps.pic_height_in_luma_samples),
			(192, 112)
		);
		assert_eq!((sps.conf_win_right_offset, sps.conf_win_bottom_offset), (13, 7));
		assert_eq!(sps.flags.conformance_window_flag(), 1);
		assert_eq!(sps.log2_max_pic_order_cnt_lsb_minus4, 8);
		assert_eq!(sps.log2_min_luma_coding_block_size_minus3, 0);
		assert_eq!(sps.log2_diff_max_min_luma_coding_block_size, 3);
		assert_eq!(sps.log2_min_luma_transform_block_size_minus2, 0);
		assert_eq!(sps.log2_diff_max_min_luma_transform_block_size, 3);
		assert_eq!(
			(
				sps.max_transform_hierarchy_depth_inter,
				sps.max_transform_hierarchy_depth_intra
			),
			(3, 2)
		);
		assert_eq!((vui.vui_num_units_in_tick, vui.vui_time_scale), (1_001, 30_000));
		assert_eq!((vps.vps_num_units_in_tick, vps.vps_time_scale), (1_001, 30_000));
		assert_eq!((vui.colour_primaries, vui.matrix_coeffs), (1, 1));
		assert_eq!(vui.flags.video_full_range_flag(), 0);
		assert_eq!(pps.flags.cu_qp_delta_enabled_flag(), 1);
		assert_eq!(pps.flags.transform_skip_enabled_flag(), 0);
	});
}

#[test]
fn pictures_map_to_standard_video() {
	let [mut h264_stream, mut h265_stream] = streams();
	let first = h264_stream.plan(true).unwrap();
	h264_stream.commit(first);
	let Planned::H264(step) = h264_stream.plan(false).unwrap() else {
		unreachable!()
	};
	let (info, slice) = codec::h264_picture(step.picture, step.slice);
	assert_eq!((info.frame_num, info.PicOrderCnt), (1, 2));
	assert_eq!((info.flags.IdrPicFlag(), info.flags.is_reference()), (0, 1));
	assert_eq!(slice.slice_type, StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P);
	assert_eq!(slice.slice_qp_delta, 0);
	let reference = step.reference.unwrap();
	let lists = codec::h264_lists(step.lists.unwrap());
	assert_eq!(lists.RefPicList0[..2], [reference.slot, 0xff]);
	let info = codec::h264_reference(step.ref_info.unwrap());
	assert_eq!(
		info.primary_pic_type,
		StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR
	);

	let first = h265_stream.plan(true).unwrap();
	let Planned::H265(ref first_step) = first else {
		unreachable!()
	};
	let (info, slice) = codec::h265_picture(first_step.picture, first_step.slice);
	assert_eq!(info.pic_type, StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR);
	assert_eq!((info.flags.IrapPicFlag(), info.flags.pic_output_flag()), (1, 1));
	assert_eq!(slice.slice_type, StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I);
	h265_stream.commit(first);
	let Planned::H265(step) = h265_stream.plan(false).unwrap() else {
		unreachable!()
	};
	let (info, slice) = codec::h265_picture(step.picture, step.slice);
	assert_eq!((info.PicOrderCntVal, info.flags.IrapPicFlag()), (1, 0));
	assert_eq!(slice.MaxNumMergeCand, 5);
	assert_eq!(slice.flags.first_slice_segment_in_pic_flag(), 1);
	let rps = codec::h265_rps(step.rps);
	assert_eq!((rps.num_negative_pics, rps.num_positive_pics), (1, 0));
	assert_eq!((rps.delta_poc_s0_minus1[0], rps.used_by_curr_pic_s0_flag), (0, 1));
}

/// What a driver returns is refused unless it keeps the picture size and reference syntax.
#[test]
fn rewritten_parameter_sets_are_verified() {
	let coded = extent(192, 112);
	let config264 = config(Codec::H264, 166, 98, 30, 500_000);
	let written = |visible, coded| fuzz::parameter_sets(Codec::H264, visible, coded).unwrap();
	let stream = Stream::H264(h264(&config264, coded));
	stream.verify(&config264, &written((166, 98), (192, 112))).unwrap();
	// Coding it at another size is the driver's choice, but showing another size is not.
	stream.verify(&config264, &written((166, 98), (176, 112))).unwrap();
	let error = stream.verify(&config264, &written((164, 98), (192, 112))).unwrap_err();
	assert!(matches!(error, Error::Headers(_)), "{error}");
	assert!(stream.verify(&config264, &[]).is_err());

	let config265 = config(Codec::H265, 166, 98, 30, 500_000);
	let written = |visible, coded| fuzz::parameter_sets(Codec::H265, visible, coded).unwrap();
	let stream = Stream::H265(h265(&config265, coded));
	stream.verify(&config265, &written((166, 98), (192, 112))).unwrap();
	let mut doubled_start_code = vec![0, 0, 1];
	doubled_start_code.extend(written((166, 98), (192, 112)));
	stream.verify(&config265, &doubled_start_code).unwrap();
	stream.verify(&config265, &written((166, 98), (256, 128))).unwrap();
	assert!(stream.verify(&config265, &written((168, 98), (192, 112))).is_err());
	assert!(stream.verify(&config265, &[]).is_err());

	let (level, _) = Level::lowest(&config265, coded, 12).unwrap();
	for tools in [
		kodecs_h265::Tools {
			depth_inter: 2,
			..TOOLS
		},
		kodecs_h265::Tools {
			depth_intra: 1,
			..TOOLS
		},
	] {
		let other = Stream::H265(H265::new(&config265, coded, level, core_tools(tools)).unwrap());
		assert!(matches!(
			other.verify(&config265, &written((166, 98), (192, 112))),
			Err(Error::Unsupported(_))
		));
	}
}

/// Every set of block sizes a driver can report makes parameter sets or is refused.
#[test]
fn every_h265_block_size_is_coded_or_refused() {
	let config = config(Codec::H265, 166, 98, 30, 500_000);
	for ctb in 0..8 {
		for transform in 0..16 {
			let caps = vk::VideoEncodeH265CapabilitiesKHR::default()
				.ctb_sizes(vk::VideoEncodeH265CtbSizeFlagsKHR::from_raw(ctb))
				.transform_block_sizes(vk::VideoEncodeH265TransformBlockSizeFlagsKHR::from_raw(transform));
			// Three splits from the largest tree must still leave at least the least transform.
			let largest = [0, 16, 32, 64][(u32::BITS - ctb.leading_zeros()) as usize];
			let coded = transform != 0 && 4 << transform.trailing_zeros() <= largest / 8;
			match codec::tools(&caps) {
				Ok(tools) => {
					assert!(coded, "{ctb:#b} {transform:#b}");
					// Miri takes a second for each.
					if cfg!(miri) && transform != 0b1111 {
						continue;
					}
					let (level, _) = Level::lowest(&config, extent(192, 128), 12).unwrap();
					H265::new(&config, extent(192, 128), level, tools).unwrap();
				}
				Err(error) => {
					assert!(!coded, "{ctb:#b} {transform:#b}");
					assert!(matches!(error, Error::Unsupported(_)), "{error}");
				}
			}
		}
	}
}

#[test]
fn unwind_safe() {
	fn check<T: std::panic::RefUnwindSafe>() {}
	check::<Codec>();
	check::<FrameRate>();
	check::<Qp>();
	check::<RateControl>();
	check::<crate::DeviceSelect>();
	check::<Config>();
	check::<crate::Applied>();
	check::<Color>();
	check::<Matrix>();
	check::<crate::Primaries>();
	check::<crate::Transfer>();
	check::<Level>();
	check::<Nv12Frame<'_>>();
	check::<crate::EncodedFrame>();
	check::<crate::DecodedFrame>();
	check::<Error>();
	#[cfg(unix)]
	{
		check::<crate::DmaBufPlane>();
		check::<crate::ExternalImageDesc>();
		check::<crate::ExternalMemory>();
		check::<crate::PixelFormat>();
		check::<crate::Timeline>();
	}
	check::<api::JobSlot>();
	check::<api::EncoderScheduler>();
	check::<api::H264Stream>();
	check::<api::H265Stream>();
	check::<api::H264DecodeCore>();
	check::<api::H265DecodeCore>();
	check::<api::HandoffState>();
	check::<api::DecodeTimeline>();
}

/// Compares the Rattle color module bit-for-bit against the independent Rust formulas.
#[test]
fn oracle_color_code_points_and_coefficients() {
	use crate::{Primaries, Transfer};
	let ref_code_points = |c: Color| -> (u8, u8, u8) {
		let p = match c.primaries {
			Primaries::Smpte170m => 6,
			Primaries::Bt470bg => 5,
			Primaries::Bt709 => 1,
			Primaries::Bt2020 => 9,
			Primaries::Unspecified => 2,
		};
		let t = match c.transfer {
			Transfer::Bt709 => 1,
			Transfer::Pq => 16,
			Transfer::Hlg => 18,
			Transfer::Unspecified => 2,
		};
		let m = match c.matrix {
			Matrix::Bt601 => 6,
			Matrix::Bt709 => 1,
			Matrix::Bt2020 => 9,
		};
		(p, t, m)
	};
	let ref_coeffs = |matrix: Matrix, full: bool| -> [[f32; 4]; 3] {
		let (kr, kb): (f32, f32) = match matrix {
			Matrix::Bt601 => (0.299, 0.114),
			Matrix::Bt709 => (0.2126, 0.0722),
			Matrix::Bt2020 => (0.2627, 0.0593),
		};
		let kg = 1.0 - kr - kb;
		let (luma, chroma, offset) = if full {
			(1.0, 1.0, 0.0)
		} else {
			(219.0 / 255.0, 224.0 / 255.0, 16.0)
		};
		let cb = chroma / (2.0 * (1.0 - kb));
		let cr = chroma / (2.0 * (1.0 - kr));
		[
			[luma * kr, luma * kg, luma * kb, offset],
			[-cb * kr, -cb * kg, cb * (1.0 - kb), 128.0],
			[cr * (1.0 - kr), -cr * kg, -cr * kb, 128.0],
		]
	};
	for matrix in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
		for full_range in [false, true] {
			for primaries in [
				Primaries::Smpte170m,
				Primaries::Bt470bg,
				Primaries::Bt709,
				Primaries::Bt2020,
				Primaries::Unspecified,
			] {
				for transfer in [Transfer::Bt709, Transfer::Pq, Transfer::Hlg, Transfer::Unspecified] {
					let color = Color {
						matrix,
						full_range,
						primaries,
						transfer,
					};
					assert_eq!(color.code_points(), ref_code_points(color));
				}
			}
			let actual = Color {
				matrix,
				full_range,
				..Color::BT709
			}
			.coefficients();
			let expected = ref_coeffs(matrix, full_range);
			for row in 0..3 {
				for col in 0..4 {
					assert_eq!(
						actual[row][col].to_bits(),
						expected[row][col].to_bits(),
						"{matrix:?} full={full_range} [{row}][{col}]"
					);
				}
			}
		}
	}
}

/// Compares alignment, rate timing, addressability guards, and decode helpers against Rust oracles.
#[test]
fn oracle_portable_config_and_decode_helpers() {
	let ref_align = |vis: u32, min: u32, acc: u32, inp: u32, max: u32| -> Option<u32> {
		let step = acc.max(inp).max(16).checked_next_multiple_of(16)?;
		vis.max(min).checked_next_multiple_of(step).filter(|&v| v <= max)
	};
	for &(vis, min, acc, inp, max) in &[
		(38, 16, 16, 16, 4096),
		(38, 64, 32, 16, 4096),
		(166, 16, 1, 1, 192),
		(166, 16, 1, 1, 175),
		(16, 16, u32::MAX, 16, u32::MAX),
		(u32::MAX, 16, 16, 16, u32::MAX),
	] {
		let expected = ref_align(vis, min, acc, inp, max).map(|v| (v, v));
		assert_eq!(
			api::align_coded_extent(vis, vis, min, min, max, max, acc, acc, inp, inp),
			expected
		);
	}

	for &(num, den) in &[(30, 1), (30_000, 1_001), (60, 1), (1, 10_000_000)] {
		let frame_ms = u32::try_from((1000 * u64::from(den)).div_ceil(u64::from(num))).unwrap_or(u32::MAX);
		assert_eq!(
			api::rate_control_timing(num, den),
			(frame_ms.saturating_mul(3), frame_ms.saturating_mul(2))
		);
	}

	// Buffer mapping and decode upload size guards, including 32-bit host limits.
	for limit in [i32::MAX as u64, isize::MAX as u64] {
		assert_eq!(
			api::check_mapping(0, 0, 1024, limit),
			Err(api::MappingError::OutOfBounds)
		);
		assert_eq!(
			api::check_mapping(1024, 1, 1024, limit),
			Err(api::MappingError::OutOfBounds)
		);
		assert_eq!(
			api::check_mapping(0, limit + 1, u64::MAX, limit),
			Err(api::MappingError::ExceedsAddressSpace)
		);
		assert_eq!(api::check_mapping(10, 20, 30, limit), Ok(20));
		assert_eq!(api::check_upload_size(0, 256, limit), None);
		assert_eq!(api::check_upload_size(1, 256, limit), Some(256));
		assert_eq!(api::check_upload_size(1, limit + 1, limit), None);
	}

	// Decode vacant layer allocation.
	assert_eq!(api::vacant_layer(1, &[]), Ok(0));
	assert_eq!(api::vacant_layer(1, &[0]), Ok(1));
	assert_eq!(api::vacant_layer(1, &[1]), Ok(0));
	assert!(api::vacant_layer(1, &[0, 1]).is_err());
	assert!(api::vacant_layer(1, &[0, 0]).is_err());
	assert!(api::vacant_layer(1, &[2]).is_err());
	assert_eq!(api::vacant_layer(4, &[0, 2, 1]), Ok(3));
	assert!(api::vacant_layer(31, &[]).is_err());

	// Decode timeline progression.
	let mut tl = api::DecodeTimeline::new();
	assert!(tl.is_first());
	assert_eq!(tl.plan_submit(), Ok((None, 1, 2)));
	tl.on_decode_submit(true, 1);
	assert_eq!(tl.pending, api::DecodePending::Decode(1));
	tl.on_copy_submit(true);
	assert_eq!(tl.pending, api::DecodePending::Copy);
	tl.on_complete(2);
	assert!(!tl.is_first());
	assert_eq!(tl.plan_submit(), Ok((Some(2), 3, 4)));
	tl.value = u64::MAX - 1;
	assert!(tl.plan_submit().is_err());
}

/// Compares `EncoderScheduler` and `HandoffState` transitions against reference state machines.
#[test]
fn oracle_scheduler_and_handoff() {
	let rate = api::Rate {
		bitrate: 1_000_000,
		fps_num: 30,
		fps_den: 1,
		gop: 3,
		min_qp: 0,
		max_qp: 51,
	};
	assert!(matches!(
		api::EncoderScheduler::new(0, rate, 2_000_000),
		Err(api::ScheduleError::InvalidDepth)
	));

	let mut sched = api::EncoderScheduler::new(2, rate, 2_000_000).unwrap();
	let mut slots = vec![api::JobSlot::idle(); 2];
	assert_eq!(sched.depth(), 2);
	assert!(sched.expect_empty().is_ok());
	assert!(sched.set_bitrate(2_000_001).is_err());
	assert!(sched.set_bitrate(1_500_000).is_ok());

	// Frame 0: first picture is always IDR.
	let p0 = sched.plan_submit(&slots, false).unwrap();
	assert_eq!((p0.job_index, p0.idr, p0.applied_rate), (0, true, None));
	// Half-submitted fill leaves state unchanged except job 0 phase/timeline.
	assert_eq!(p0.signal_timeline, 1);
	sched.mark_filled(&mut slots, 0, p0.signal_timeline);
	assert_eq!(sched.job_phase(&slots, 0), (api::JobPhase::Filled, 1));
	assert!(sched.expect_empty().is_ok());
	let p0_retry = sched.plan_submit(&slots, false).unwrap();
	assert_eq!(
		(
			p0_retry.job_index,
			p0_retry.wait_phase,
			p0_retry.wait_timeline,
			p0_retry.idr
		),
		(0, api::JobPhase::Filled, 1, true)
	);
	sched.mark_job_idle(&mut slots, 0);
	assert_eq!(p0_retry.signal_timeline, 2);
	sched.mark_filled(&mut slots, 0, p0_retry.signal_timeline);
	sched.commit_submit(&mut slots, 0, 100, true);
	assert_eq!(sched.in_flight(), 1);

	// Frame 1: P-picture on slot 1, queue then full.
	let p1 = sched.plan_submit(&slots, false).unwrap();
	assert_eq!((p1.job_index, p1.idr), (1, false));
	sched.commit_submit(&mut slots, 1, 200, false);
	assert_eq!(sched.in_flight(), 2);
	assert_eq!(sched.plan_submit(&slots, false), Err(api::ScheduleError::QueueFull));

	// Receive 0, submit 2 (P), receive 1, submit 3 (GOP=3 triggers IDR).
	assert_eq!(
		sched.begin_receive(&slots),
		Ok(api::ReceiveAction::ReadJob {
			job_index: 0,
			timestamp: 100,
			keyframe: true
		})
	);
	sched.finish_read(&mut slots, 0, true, true);
	let p2 = sched.plan_submit(&slots, false).unwrap();
	assert_eq!((p2.job_index, p2.idr), (0, false));
	sched.commit_submit(&mut slots, 0, 300, false);
	assert_eq!(
		sched.begin_receive(&slots),
		Ok(api::ReceiveAction::ReadJob {
			job_index: 1,
			timestamp: 200,
			keyframe: false
		})
	);
	sched.finish_read(&mut slots, 1, true, true);
	let p3 = sched.plan_submit(&slots, false).unwrap();
	assert_eq!((p3.job_index, p3.idr), (1, true));

	// Failed read poisons future submits and receives.
	assert_eq!(
		sched.begin_receive(&slots),
		Ok(api::ReceiveAction::ReadJob {
			job_index: 0,
			timestamp: 300,
			keyframe: false
		})
	);
	sched.finish_read(&mut slots, 0, false, false);
	assert_eq!(
		sched.job_phase(&slots, 0).0,
		api::JobPhase::Encoding {
			timestamp: 300,
			keyframe: false
		}
	);
	assert_eq!(sched.plan_submit(&slots, false), Err(api::ScheduleError::Failed));
	assert_eq!(sched.begin_receive(&slots), Err(api::ScheduleError::Failed));

	// Multi-depth model check across depths 1, 2, 3, 4, 8: compare against a reference FIFO queue
	// through wraparound, half-submitted fills, flushes, partial drains, and mid-queue failure.
	for depth in [1usize, 2, 3, 4, 8] {
		let mut sched = api::EncoderScheduler::new(depth, rate, 2_000_000).unwrap();
		let mut slots = vec![api::JobSlot::idle(); depth];
		let mut pending = std::collections::VecDeque::<(usize, u64, bool)>::new();
		let mut ready = std::collections::VecDeque::<(u64, bool)>::new();
		let mut since_idr = 0u32;
		let mut started = false;
		let mut ts = 10u64;
		let mut seed = 0x9e37_79b9_7f4a_7c15_u64 ^ (depth as u64);
		let mut next_u64 = || {
			seed ^= seed << 13;
			seed ^= seed >> 7;
			seed ^= seed << 17;
			seed
		};

		let steps = if cfg!(miri) { 24 } else { 120 };
		for _ in 0..steps {
			let op = next_u64() % 5;
			match op {
				// Submit (or half-submit fill failure)
				0..=2 => {
					let force = next_u64() % 7 == 0;
					let full = pending.len() + ready.len() >= depth;
					let res = sched.plan_submit(&slots, force);
					if full {
						assert_eq!(res, Err(api::ScheduleError::QueueFull));
						continue;
					}
					let plan = res.unwrap();
					assert!(plan.job_index < depth);
					assert!(
						!pending.iter().any(|&(idx, _, _)| idx == plan.job_index),
						"depth={depth}: reused pending slot {}",
						plan.job_index
					);
					let expected_idr = !started || force || since_idr >= rate.gop;
					assert_eq!(plan.idr, expected_idr);
					sched.mark_job_idle(&mut slots, plan.job_index);
					sched.mark_filled(&mut slots, plan.job_index, plan.signal_timeline);
					// Occasionally simulate encode-submit failure after fill succeeded.
					if next_u64() % 6 == 0 {
						assert_eq!(
							sched.job_phase(&slots, plan.job_index),
							(api::JobPhase::Filled, plan.signal_timeline)
						);
						continue;
					}
					sched.commit_submit(&mut slots, plan.job_index, ts, plan.idr);
					pending.push_back((plan.job_index, ts, plan.idr));
					started = true;
					since_idr = if plan.idr { 1 } else { since_idr + 1 };
					ts += 1;
				}
				// Receive one
				3 => {
					let action = sched.begin_receive(&slots).unwrap();
					if ready.pop_front().is_some() {
						assert_eq!(action, api::ReceiveAction::TakeReady);
					} else if let Some((idx, expected_ts, expected_key)) = pending.pop_front() {
						assert_eq!(
							action,
							api::ReceiveAction::ReadJob {
								job_index: idx,
								timestamp: expected_ts,
								keyframe: expected_key,
							}
						);
						sched.finish_read(&mut slots, idx, true, true);
					} else {
						assert_eq!(action, api::ReceiveAction::Empty);
					}
				}
				// Flush all pending into ready
				_ => {
					while let Some((idx, expected_ts, expected_key)) = pending.pop_front() {
						assert_eq!(
							sched.begin_flush_step(&slots),
							Ok(Some((idx, expected_ts, expected_key)))
						);
						sched.finish_flush_step(&mut slots, idx, true, true);
						ready.push_back((expected_ts, expected_key));
					}
					assert_eq!(sched.begin_flush_step(&slots), Ok(None));
				}
			}
			assert_eq!(sched.in_flight(), pending.len() + ready.len());
		}

		// Fill to capacity, then fail in the middle of flush: prefix stays receivable, tail stays Encoding for Drop.
		while pending.len() + ready.len() < depth {
			let plan = sched.plan_submit(&slots, false).unwrap();
			sched.mark_job_idle(&mut slots, plan.job_index);
			sched.mark_filled(&mut slots, plan.job_index, plan.signal_timeline);
			sched.commit_submit(&mut slots, plan.job_index, ts, plan.idr);
			pending.push_back((plan.job_index, ts, plan.idr));
			ts += 1;
		}
		if !pending.is_empty() {
			let fail_at = pending.len() / 2;
			for step in 0..=fail_at {
				let (idx, expected_ts, expected_key) = pending.pop_front().unwrap();
				assert_eq!(
					sched.begin_flush_step(&slots),
					Ok(Some((idx, expected_ts, expected_key)))
				);
				if step < fail_at {
					sched.finish_flush_step(&mut slots, idx, true, true);
					ready.push_back((expected_ts, expected_key));
				} else {
					sched.finish_flush_step(&mut slots, idx, false, false);
				}
			}
			// Already-completed ready items still drain before Err(Failed).
			while ready.pop_front().is_some() {
				assert_eq!(sched.begin_receive(&slots), Ok(api::ReceiveAction::TakeReady));
			}
			assert_eq!(sched.begin_receive(&slots), Err(api::ScheduleError::Failed));
			assert_eq!(sched.plan_submit(&slots, false), Err(api::ScheduleError::Failed));
			// Remaining pending jobs are still marked Encoding so Drop drains them.
			for &(idx, _, _) in &pending {
				assert!(matches!(sched.job_phase(&slots, idx).0, api::JobPhase::Encoding { .. }));
			}
		}
	}

	// HandoffState with timeline.
	let mut h = api::HandoffState::new(true);
	assert!(api::HandoffState::check_pair(5, 5).is_err());
	assert!(api::HandoffState::check_pair(5, 6).is_ok());
	assert!(h.plan_acquire(None).is_err());
	assert!(h.plan_acquire(Some(0)).is_err());
	assert_eq!(h.plan_acquire(Some(3)), Ok((false, Some(3))));
	h.commit_acquire(Some(3));
	assert!(h.plan_acquire(Some(4)).is_err());
	assert!(h.plan_release(Some(3)).is_err());
	assert_eq!(h.plan_release(Some(4)), Ok(Some(4)));
	h.commit_release(Some(4));
	assert_eq!(h.plan_acquire(Some(5)), Ok((true, Some(5))));
	h.commit_wait_release();
	assert_eq!(h.phase, api::HandoffPhase::Idle);
}

#[test]
fn session_plan_enforces_queue_depth_driver_and_memory_limits() {
	let base_caps = api::EncodeCaps {
		min_width: 16,
		min_height: 16,
		max_width: 4096,
		max_height: 4096,
		access_width: 16,
		access_height: 16,
		input_width: 16,
		input_height: 16,
		dpb_slots: 2,
		active_references: 1,
		l0_references: 1,
		alignment: 256,
		supports_cbr: true,
		max_rate_control_layers: 1,
		supports_feedback: true,
		requires_gop_remaining: false,
		min_qp: 0,
		max_qp: 51,
		max_bitrate: 50_000_000,
		max_level: 18,
		max_memory_allocations: 4096,
		max_device_local_heap: 1 << 30,
		max_host_visible_heap: 1 << 30,
	};
	let base_req = api::EncodeRequest {
		codec: api::Codec::H264,
		width: 1920,
		height: 1080,
		fps_num: 30,
		fps_den: 1,
		bitrate: 6_000_000,
		qp: None,
		host_limit: isize::MAX as u64,
		queue_depth: 4,
	};
	assert!(api::encode_session_plan(base_caps, base_req).is_ok());
	assert_eq!(
		api::encode_session_plan(
			base_caps,
			api::EncodeRequest {
				queue_depth: 0,
				..base_req
			}
		),
		Err(api::SessionSetupError::InvalidQueueDepth)
	);
	// max_memory_allocations = 11 allows (11 - 2) / 3 = 3 jobs.
	let tight_allocs = api::EncodeCaps {
		max_memory_allocations: 11,
		..base_caps
	};
	assert!(
		api::encode_session_plan(
			tight_allocs,
			api::EncodeRequest {
				queue_depth: 3,
				..base_req
			}
		)
		.is_ok()
	);
	assert_eq!(
		api::encode_session_plan(
			tight_allocs,
			api::EncodeRequest {
				queue_depth: 4,
				..base_req
			}
		),
		Err(api::SessionSetupError::QueueDepthExceedsDevice(3))
	);
	// 1920x1088 NV12 input is 3,133,440 bytes; depth 4 + 2 DPB = 6 surfaces = 18,800,640 bytes.
	let input_bytes = 1920u64 * 1088 * 3 / 2;
	let tight_vram = api::EncodeCaps {
		max_device_local_heap: input_bytes * 5,
		..base_caps
	};
	assert!(
		api::encode_session_plan(
			tight_vram,
			api::EncodeRequest {
				queue_depth: 3,
				..base_req
			}
		)
		.is_ok()
	);
	assert_eq!(
		api::encode_session_plan(
			tight_vram,
			api::EncodeRequest {
				queue_depth: 4,
				..base_req
			}
		),
		Err(api::SessionSetupError::QueueDepthExceedsMemory(3))
	);
	let plan = api::encode_session_plan(base_caps, base_req).unwrap();
	let tight_host = api::EncodeCaps {
		max_host_visible_heap: plan.bitstream_size * 3,
		..base_caps
	};
	assert!(
		api::encode_session_plan(
			tight_host,
			api::EncodeRequest {
				queue_depth: 3,
				..base_req
			}
		)
		.is_ok()
	);
	assert_eq!(
		api::encode_session_plan(
			tight_host,
			api::EncodeRequest {
				queue_depth: 4,
				..base_req
			}
		),
		Err(api::SessionSetupError::QueueDepthExceedsMemory(3))
	);
}

/// Compare the generated decode plan with the Rust fixture writer and the DPB
/// history of the original Vulkan decoder. In particular, padded H.264 list
/// entries are not extra reference pictures and H.265 RPS indices name layers.
#[test]
fn decode_picture_headers_and_references() {
	let mut avc = api::H264DecodeCore::new();
	let mut hevc = api::H265DecodeCore::new();
	for n in [0, 1, 2, 3, 0] {
		let layer = (n % 2) as u8;
		let previous = 1 - layer;
		let bytes = fuzz::decode_unit(Codec::H264, n);
		let step = avc.prepare(&bytes).unwrap();
		let pic = step.picture.unwrap();
		assert_eq!((pic.format.width, pic.format.height), (38, 18));
		assert_eq!((pic.idr, pic.layer), (n == 0, layer));
		assert_eq!(pic.pic_info.frame_num, n as u16);
		assert_eq!(pic.pic_info.pic_order_cnt, [2 * n as i32; 2]);
		assert_eq!(pic.slice_offsets, [0]);
		assert_eq!(&pic.slice_bytes[..3], &[0, 0, 1]);
		assert!(bytes.ends_with(&pic.slice_bytes));
		assert_eq!(pic.refs.len(), usize::from(n != 0));
		if n != 0 {
			let (slot, info) = pic.refs[0];
			assert_eq!(slot, previous);
			assert_eq!(info.frame_num, (n - 1) as u16);
			assert_eq!(info.pic_order_cnt, [2 * (n as i32 - 1); 2]);
			assert!(!info.used_for_long_term);
		}
		let (slot, bumped, len) = avc.commit(pic.commit).unwrap();
		assert_eq!(&bumped[..len], &[slot]);

		let bytes = fuzz::decode_unit(Codec::H265, n);
		let step = hevc.prepare(&bytes).unwrap();
		let pic = step.picture.unwrap();
		assert_eq!((pic.format.width, pic.format.height), (38, 18));
		assert_eq!((pic.restart, pic.layer), (n == 0, layer));
		assert_eq!((pic.pic_info.is_idr, pic.pic_info.poc), (n == 0, n as i32));
		assert_eq!(pic.slice_offsets, [0]);
		assert_eq!(&pic.slice_bytes[..3], &[0, 0, 1]);
		assert!(bytes.ends_with(&pic.slice_bytes));
		assert_eq!(pic.refs.len(), usize::from(n != 0));
		let mut before = [0xff; 8];
		if n != 0 {
			before[0] = previous;
			let (slot, info) = pic.refs[0];
			assert_eq!((slot, info.poc), (previous, n as i32 - 1));
			assert!(!info.used_for_long_term);
		}
		assert_eq!(pic.pic_info.ref_pic_set_st_curr_before, before);
		assert_eq!(pic.pic_info.ref_pic_set_st_curr_after, [0xff; 8]);
		assert_eq!(pic.pic_info.ref_pic_set_lt_curr, [0xff; 8]);
		let (slot, bumped, len) = hevc.commit(pic.commit).unwrap();
		let slot = slot.expect("visible HEVC picture");
		assert_eq!(&bumped[..len], &[slot]);
	}
	assert_eq!(avc.flush().1, 0);
	assert_eq!(hevc.flush().1, 0);
	for result in [
		avc.prepare(&fuzz::decode_unit(Codec::H264, 1)).map(|_| ()),
		hevc.prepare(&fuzz::decode_unit(Codec::H265, 1)).map(|_| ()),
	] {
		assert!(matches!(result, Err(api::DecodeError::Bitstream(_))));
	}
}
