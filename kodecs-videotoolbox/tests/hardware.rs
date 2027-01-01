#![cfg(target_vendor = "apple")]

use kodecs_h264_harness::{access_units, conformance};
use kodecs_videotoolbox::{
	AccessUnit, Codec, Config, Decoder, Encoder, Error, FrameDrops, FrameRate, PixelBuffer, Profile, Range,
};
use std::num::NonZeroU32;

fn roundtrip(profile: Profile, range: Range) {
	// A non-aligned width exercises row padding in both CPU paths.
	let (w, h) = (322, 240);
	let n = |value| NonZeroU32::new(value).unwrap();
	let framerate = FrameRate::new(n(30000), n(1001));
	let mut config = Config::new(profile, n(w as u32), n(h as u32), framerate, n(1_000_000)).unwrap();
	config.color.range = range;
	config.rate.frame_drops = FrameDrops::Never;
	let mut encoder = Encoder::new(config).unwrap();
	let mut decoder = Decoder::low_delay(profile.codec());
	let mut i420 = vec![96; w * h * 3 / 2];
	i420[w * h..w * h * 5 / 4].fill(112);
	i420[w * h * 5 / 4..].fill(144);
	let input = PixelBuffer::from_i420(w, h, range, &i420).unwrap();
	assert_eq!(input.to_i420().unwrap(), i420);
	let nv12 = input.to_nv12().unwrap();
	let second = PixelBuffer::from_nv12(w, h, range, &nv12).unwrap();
	assert_eq!(second.to_i420().unwrap(), i420);
	assert!(matches!(
		PixelBuffer::from_nv12(w, h, range, &nv12[1..]),
		Err(Error::Layout)
	));
	let mut surface = input;
	for i in 0..5 {
		// Across the sign bit of the time VideoToolbox carries.
		let timestamp = i64::MAX as u64 - 1 + i;
		let encoded = encoder.encode(&surface, timestamp, i == 3).unwrap().unwrap();
		assert_eq!((encoded.timestamp, encoded.keyframe), (timestamp, i == 0 || i == 3));
		let unit = AccessUnit::parse(profile.codec(), &encoded.payload).unwrap();
		assert_eq!(unit.parameters.ordered().is_ok(), encoded.keyframe);
		if encoded.keyframe {
			assert_eq!(unit.parameters.sequence().unwrap().1, range);
		}
		let frames = decoder.decode(&encoded.payload, timestamp).unwrap();
		assert_eq!(frames.len(), 1);
		let decoded = &frames[0];
		assert_eq!(decoded.timestamp, timestamp);
		let pixels = &decoded.pixels;
		assert_eq!((pixels.width(), pixels.height(), pixels.range()), (w, h, range));
		let actual = pixels.to_i420().unwrap();
		assert_eq!(actual.len(), i420.len());
		// Distinguish luma, Cb and Cr on a lossy encode using their midpoints.
		assert!(actual[..w * h].iter().all(|&x| x < 104));
		assert!(actual[w * h..w * h * 5 / 4].iter().all(|&x| (104..128).contains(&x)));
		assert!(actual[w * h * 5 / 4..].iter().all(|&x| x > 128));
		// SAFETY: the decoder is done with this picture, and nothing here writes to it.
		surface = unsafe { PixelBuffer::import(pixels.buffer().clone()) }.unwrap();
		assert!(std::ptr::eq(&**surface.buffer(), &**pixels.buffer()));
	}
	assert!(decoder.finish().is_empty());
	drop(encoder);
	assert_eq!(surface.to_nv12().unwrap().len(), nv12.len());
}

#[test]
#[ignore = "requires VideoToolbox hardware"]
fn h264() {
	roundtrip(Profile::H264High, Range::Video);
	roundtrip(Profile::H264Main, Range::Full);
	roundtrip(Profile::H264Baseline, Range::Video);
}

#[test]
#[ignore = "requires VideoToolbox hardware"]
fn h265() {
	roundtrip(Profile::H265Main, Range::Video);
	roundtrip(Profile::H265Main, Range::Full);
}

#[test]
#[ignore = "requires VideoToolbox hardware"]
fn h264_conformance() {
	// AVC Baseline and a reordered CABAC sequence. Use the harness's
	// independent output permutation to provide the presentation timestamps.
	for name in ["BA1_Sony_D", "CABA3_SVA_B"] {
		let stream = conformance::stream(name).unwrap();
		let archive = conformance::Archive::open(stream).unwrap();
		let input = archive.bitstream().unwrap();
		let reference = archive.reference().unwrap();
		let units = access_units(&input, true).unwrap();
		let mut times = vec![0; units.0.len()];
		let order = stream.order();
		assert_eq!(times.len(), order.len());
		for (time, index) in order.iter().enumerate() {
			times[*index] = time as u64;
		}
		let mut decoder = Decoder::new(Codec::H264);
		let mut frames = Vec::new();
		for (au, timestamp) in units.iter(&input).zip(times) {
			frames.extend(decoder.decode(au, timestamp).unwrap());
		}
		frames.extend(decoder.finish());
		assert_eq!(frames.len(), order.len());
		let mut start = 0;
		for (i, frame) in frames.iter().enumerate() {
			assert_eq!(frame.timestamp, i as u64);
			let bytes = frame.pixels.to_i420().unwrap();
			assert_eq!(
				Some((frame.pixels.width(), frame.pixels.height())),
				units.0[order[i]].size
			);
			let end = start + bytes.len();
			assert!(
				bytes == reference[start..end],
				"{name} picture {i} disagrees with ITU reference"
			);
			start = end;
		}
		assert_eq!(start, reference.len());
	}
}

#[test]
#[ignore = "requires VideoToolbox hardware"]
fn errors_keep_reordered_pictures() {
	// A failure mid-stream must not lose the pictures held for reordering.
	let stream = conformance::stream("CABA3_SVA_B").unwrap();
	let archive = conformance::Archive::open(stream).unwrap();
	let input = archive.bitstream().unwrap();
	let units = access_units(&input, true).unwrap();
	let mut decoder = Decoder::new(Codec::H264);
	let mut frames = Vec::new();
	let mut held = false;
	for (i, au) in units.iter(&input).take(6).enumerate() {
		frames.extend(decoder.decode(au, i as u64).unwrap());
		held |= frames.len() <= i;
	}
	assert!(held, "the stream reorders");
	let mut broken = units.iter(&input).next().unwrap().to_vec();
	broken.extend([0, 0, 1, 0x67, 1]);
	assert!(decoder.decode(&broken, 0).is_err());
	frames.extend(decoder.finish());
	let times: Vec<_> = frames.iter().map(|frame| frame.timestamp).collect();
	assert_eq!(times, [0, 1, 2, 3, 4, 5]);
}
