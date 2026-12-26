use super::*;

#[test]
fn capture_reports_color_and_field_without_requesting_them() {
	let mut raw = Format::new(640, 480, FourCC::new(b"MJPG")).to_raw();
	raw.field = v4l2_field_V4L2_FIELD_TOP;
	raw.colorspace = v4l2_colorspace_V4L2_COLORSPACE_JPEG;
	raw.__bindgen_anon_1.ycbcr_enc = v4l2_ycbcr_encoding_V4L2_YCBCR_ENC_601;
	raw.quantization = v4l2_quantization_V4L2_QUANTIZATION_FULL_RANGE;
	raw.xfer_func = v4l2_xfer_func_V4L2_XFER_FUNC_SRGB;
	let format = Format::from_raw(raw);
	assert_eq!(format.field(), Code::Known(Field::Top));
	assert_eq!(
		format.color(),
		Colorimetry {
			space: Code::Known(ColorSpace::Jpeg),
			encoding: Code::Known(Encoding::Bt601),
			transfer: Code::Known(Transfer::Srgb),
			quantization: Code::Known(Quantization::Full),
		}
	);

	let request = Format::from_raw(format.to_raw());
	assert_eq!(request.color(), Colorimetry::default());
	assert_eq!(request.field(), Code::Default);

	// Single-planar codes can use all 32 bits, even in the encoding union.
	raw.__bindgen_anon_1.ycbcr_enc = 0x101;
	raw.xfer_func = u32::MAX;
	raw.quantization = 0;
	let color = Format::from_raw(raw).color();
	assert_eq!(color.space, format.color().space);
	assert_eq!(
		(color.encoding, color.transfer, color.quantization),
		(Code::Unknown(0x101), Code::Unknown(u32::MAX), Code::Default)
	);
}

#[test]
fn capture_distinguishes_every_field_order() {
	let mut raw = Format::new(640, 480, FourCC::new(b"YUYV")).to_raw();
	for (code, expected) in [
		(v4l2_field_V4L2_FIELD_ANY, Code::Default),
		(v4l2_field_V4L2_FIELD_NONE, Code::Known(Field::None)),
		(v4l2_field_V4L2_FIELD_TOP, Code::Known(Field::Top)),
		(v4l2_field_V4L2_FIELD_BOTTOM, Code::Known(Field::Bottom)),
		(v4l2_field_V4L2_FIELD_INTERLACED, Code::Known(Field::Interlaced)),
		(v4l2_field_V4L2_FIELD_SEQ_TB, Code::Known(Field::SeqTb)),
		(v4l2_field_V4L2_FIELD_SEQ_BT, Code::Known(Field::SeqBt)),
		(v4l2_field_V4L2_FIELD_ALTERNATE, Code::Known(Field::Alternate)),
		(v4l2_field_V4L2_FIELD_INTERLACED_TB, Code::Known(Field::InterlacedTb)),
		(v4l2_field_V4L2_FIELD_INTERLACED_BT, Code::Known(Field::InterlacedBt)),
		(u32::MAX, Code::Unknown(u32::MAX)),
	] {
		raw.field = code;
		assert_eq!(Format::from_raw(raw).field(), expected);
	}
}
