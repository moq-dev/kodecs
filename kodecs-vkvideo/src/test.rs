//! What needs no GPU: configuration, levels, and the syntax and references of each picture.

use crate::codec::{self, Coded, H264, H265, Header, MAX_GOP, Picture, Stream};
use crate::fuzz::{self, TOOLS};
use crate::{Codec, Color, Config, Error, FrameRate, Level, Matrix, Nv12Frame, Qp, RateControl};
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
	H265::new(config, coded, level, TOOLS).unwrap()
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
			let (picture, next) = stream.next(idr).unwrap();
			let Picture {
				current,
				reference,
				header,
			} = picture;
			assert_eq!(current.idr(), idr);
			assert_eq!(reference, last.filter(|_| !idr));
			assert!(current.slot < 2);
			if let Some(reference) = reference {
				assert_ne!(reference.slot, current.slot, "a picture would overwrite its reference");
				assert_eq!(current.number, reference.number + 1);
			}
			assert_eq!(current.poc, current.number as i32 * step);
			if let Header::H264(header) = header {
				assert_eq!(header.frame_num, current.number);
				assert_eq!(header.idr_pic_id.is_some(), idr);
				idr_pic_ids.extend(header.idr_pic_id);
			}
			last = Some(current);
			stream = next;
		}
		if matches!(stream, Stream::H264(_)) {
			assert_eq!(idr_pic_ids, [0, 1, 2]);
		}
	}
}

/// A picture that was planned but never submitted leaves no trace.
#[test]
fn an_abandoned_picture_changes_nothing() {
	for stream in streams() {
		let (_, stream) = stream.next(true).unwrap();
		let (first, _) = stream.next(false).unwrap();
		let (_, _) = stream.next(true).unwrap();
		let (again, _) = stream.next(false).unwrap();
		assert_eq!((first.current, first.reference), (again.current, again.reference));
	}
}

/// The longest GOP neither wraps a count nor loses its reference.
#[test]
#[cfg_attr(miri, ignore = "slow")]
fn the_longest_gop_never_wraps() {
	for mut stream in streams() {
		for number in 0..MAX_GOP {
			let (picture, next) = stream.next(number == 0).unwrap();
			assert_eq!(picture.current.number, number);
			match picture.header {
				Header::H264(header) => {
					assert_eq!(header.pic_order_cnt_lsb, picture.current.poc as u32);
				}
				Header::H265(header) => {
					assert_eq!(i32::from(header.pic_order_cnt_lsb), picture.current.poc);
				}
			}
			stream = next;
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
	let [Stream::H264(h264), Stream::H265(h265)] = streams() else {
		unreachable!()
	};
	let (_, next) = Stream::H264(h264.clone()).next(true).unwrap();
	let (picture, _) = next.next(false).unwrap();
	let Header::H264(header) = &picture.header else {
		unreachable!()
	};
	let (info, slice) = codec::h264_picture(picture.current, &h264.pps, header);
	assert_eq!((info.frame_num, info.PicOrderCnt), (1, 2));
	assert_eq!((info.flags.IdrPicFlag(), info.flags.is_reference()), (0, 1));
	assert_eq!(slice.slice_type, StdVideoH264SliceType_STD_VIDEO_H264_SLICE_TYPE_P);
	assert_eq!(slice.slice_qp_delta, 0);
	let reference = picture.reference.unwrap();
	let lists = codec::h264_lists(reference);
	assert_eq!(lists.RefPicList0[..2], [reference.slot, 0xff]);
	let info = codec::h264_reference(reference);
	assert_eq!(
		info.primary_pic_type,
		StdVideoH264PictureType_STD_VIDEO_H264_PICTURE_TYPE_IDR
	);

	let (first, next) = Stream::H265(h265.clone()).next(true).unwrap();
	let Header::H265(header) = &first.header else {
		unreachable!()
	};
	let (info, slice) = codec::h265_picture(first.current, 0, &h265.pps, header);
	assert_eq!(info.pic_type, StdVideoH265PictureType_STD_VIDEO_H265_PICTURE_TYPE_IDR);
	assert_eq!((info.flags.IrapPicFlag(), info.flags.pic_output_flag()), (1, 1));
	assert_eq!(slice.slice_type, StdVideoH265SliceType_STD_VIDEO_H265_SLICE_TYPE_I);
	let (picture, _) = next.next(false).unwrap();
	let Header::H265(header) = &picture.header else {
		unreachable!()
	};
	let (info, slice) = codec::h265_picture(picture.current, 0, &h265.pps, header);
	assert_eq!((info.PicOrderCntVal, info.flags.IrapPicFlag()), (1, 0));
	assert_eq!(slice.MaxNumMergeCand, 5);
	assert_eq!(slice.flags.first_slice_segment_in_pic_flag(), 1);
	let rps = codec::h265_rps(&header.short_term_ref_pic_set);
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
		let other = Stream::H265(H265::new(&config265, coded, level, tools).unwrap());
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
