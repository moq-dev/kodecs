use super::coded_size;

#[test]
fn a_coded_buffer_holds_three_bytes_per_macroblock_pixel_and_headers() {
	assert_eq!(coded_size((1920, 1080)).expect("a 1080p size"), 3 * 1920 * 1088 + 65536);
}

#[test]
fn a_size_past_usize_or_u32_is_refused() {
	coded_size((u32::MAX, 16)).expect_err("a width past u32 once rounded up");
	#[cfg(target_pointer_width = "64")]
	coded_size((u32::MAX - 15, u32::MAX - 15)).expect_err("three times the area overflows usize");
}

#[test]
fn quantizer_bounds_follow_the_codec() {
	use super::{quantizers, Codec};
	for codec in [Codec::H264, Codec::H265] {
		assert_eq!(quantizers(codec, None).unwrap(), (24, 51));
		assert!(quantizers(codec, Some(&(0..=52))).is_err());
	}
	assert_eq!(quantizers(Codec::Av1, None).unwrap(), (32, 255));
	assert_eq!(quantizers(Codec::Av1, Some(&(0..=255))).unwrap(), (0, 255));
	for codec in [Codec::H264, Codec::H265, Codec::Av1] {
		assert_eq!(quantizers(codec, Some(&(1..=1))).unwrap(), (1, 1));
		assert!(quantizers(codec, Some(&(0..=0))).is_err());
		let mut empty = 5..=5;
		empty.next();
		assert!(quantizers(codec, Some(&empty)).is_err());
	}
}

/// A still scene turns to fresh noise halfway through a three-second clip.
/// A ten-second GOP keeps periodic IDRs out of the rate measurement.
#[test]
#[ignore = "requires a VA-API render node"]
fn a_still_scene_turning_busy_holds_the_bitrate() {
	use super::{Codec, Config, Encoder};
	use crate::testing::{device, encode_config};

	for codec in [Codec::H264, Codec::H265] {
		let config = Config {
			codec,
			device: Some(device()),
			..encode_config(640, 360, 2_000_000, 300)
		};
		let fps = config.framerate as usize;
		let width = config.width as usize;
		let pixels = width * config.height as usize;
		let mut encoder = Encoder::new(config).expect("open encoder");
		let mut frame = vec![128; pixels * 3 / 2];
		// Grayscale RGB to limited-range NV12 with neutral chroma.
		let luma = |gray: u8| 16 + ((220 * u16::from(gray) + 128) >> 8) as u8;
		for (i, sample) in frame[..pixels].iter_mut().enumerate() {
			let (x, y) = (i % width, i / width);
			*sample = luma((((x * 7) ^ (y * 13)) & 0xff) as u8 / 2 + ((x / 9 + y / 5) % 2) as u8 * 64);
		}
		let mut noise = 0x2545_f491_4f6c_dd1d_u64;
		let mut sizes = Vec::new();
		for step in 0..3 * fps {
			if step >= 3 * fps / 2 {
				for sample in &mut frame[..pixels] {
					noise ^= noise << 13;
					noise ^= noise >> 7;
					noise ^= noise << 17;
					*sample = luma(noise as u8);
				}
			}
			sizes.push(encoder.encode_nv12(&frame, false).expect("encode").len());
		}
		let peak = sizes[fps..]
			.windows(fps)
			.map(|w| w.iter().sum::<usize>() * 8)
			.max()
			.unwrap();
		// The downstream 2 Mbit/s test allows 30% overshoot in any settled second.
		eprintln!("{codec:?} peaked at {peak} bits/s");
		assert!(peak <= 2_600_000, "{codec:?} peaked at {peak} bits/s");
	}
}
