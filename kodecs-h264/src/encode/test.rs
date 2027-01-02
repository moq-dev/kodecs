use std::num::NonZeroU32;

use super::*;
use crate::rng::Rng;
use crate::{Decoder, PlaneRef};

const PROFILES: [Profile; 3] = [Profile::ConstrainedBaseline, Profile::Main, Profile::High];

/// An I420 frame of `width` by `height`.
struct Frame {
	width: usize,
	height: usize,
	planes: [Vec<u8>; 3],
}

impl Frame {
	/// A frame mixing what intra coding meets: gradients, flat areas, edges, and noise, with
	/// `n` moving it.
	fn new(width: usize, height: usize, n: usize, rng: &mut Rng) -> Self {
		let planes = std::array::from_fn(|index| {
			let shift = usize::from(index > 0);
			let (w, h) = (width >> shift, height >> shift);
			let mut plane = vec![0u8; w * h];
			for y in 0..h {
				for x in 0..w {
					let (gx, gy) = (x << shift, y << shift);
					plane[y * w + x] = match ((gx + 3 * n) / 24 + gy / 20) % 4 {
						0 => (gx * 255 / width.max(1)) as u8,
						1 => 40 + 50 * index as u8,
						2 => {
							if (gx / 3 + gy / 5) % 2 == 0 {
								16
							} else {
								235
							}
						}
						_ => rng.below(256) as u8,
					};
				}
			}
			plane
		});
		Self { width, height, planes }
	}

	fn planes(&self) -> Yuv420<'_> {
		let plane = |index: usize, shift| PlaneRef {
			data: &self.planes[index],
			stride: self.width >> shift,
			width: self.width >> shift,
			height: self.height >> shift,
		};
		Yuv420 {
			y: plane(0, 0),
			cb: plane(1, 1),
			cr: plane(2, 1),
		}
	}
}

/// An encoder on one thread, and others on 2, 3, and 8, which must do exactly what it does.
struct Encoders {
	one: Encoder,
	more: [Encoder; 3],
}

impl Encoders {
	fn new(config: Config) -> Result<Self, Error> {
		let with = |threads| {
			Encoder::new(Config {
				threads: NonZeroUsize::new(threads).unwrap(),
				..config
			})
		};
		Ok(Self {
			one: with(1)?,
			more: [with(2)?, with(3)?, with(8)?],
		})
	}

	fn encode(&mut self, frame: Yuv420<'_>, key: bool, out: &mut Vec<u8>) -> Result<Encoded, Error> {
		let start = out.len();
		let result = self.one.encode(frame, key, out);
		for encoder in &mut self.more {
			let mut stream = Vec::new();
			assert_eq!(encoder.encode(frame, key, &mut stream), result);
			let size = (frame.y.width, frame.y.height);
			let threads = encoder.config.threads;
			assert!(stream == out[start..], "{size:?} on {threads} threads: another stream");
			let [want, got] = [&self.one, encoder].map(Encoder::reconstruction);
			assert!(
				samples(got.planes()) == samples(want.planes()),
				"{size:?} on {threads} threads: another reconstruction"
			);
		}
		result
	}

	fn set_rate(&mut self, rate: Rate) -> Result<(), Error> {
		let result = self.one.set_rate(rate);
		for encoder in &mut self.more {
			assert_eq!(encoder.set_rate(rate), result);
		}
		result
	}

	fn config(&self) -> &Config {
		self.one.config()
	}

	fn reconstruction(&self) -> &Picture {
		self.one.reconstruction()
	}
}

/// Each plane's cropped samples, row by row.
fn samples(frame: Yuv420<'_>) -> Vec<u8> {
	let mut out = Vec::new();
	for plane in [frame.y, frame.cb, frame.cr] {
		for row in 0..plane.height {
			out.extend_from_slice(&plane.data[row * plane.stride..][..plane.width]);
		}
	}
	out
}

/// PSNR of `got` against `want`, in dB.
fn psnr(want: &[u8], got: &[u8]) -> f64 {
	let sse: f64 = want
		.iter()
		.zip(got)
		.map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
		.sum();
	10.0 * (255.0f64.powi(2) * want.len() as f64 / sse.max(1e-9)).log10()
}

/// Encodes `frames` frames of `width` by `height` at `qp`, decodes them with the crate's own
/// decoder, and checks every picture against the encoder's reconstruction, bit for bit,
/// returning the stream and the least PSNR against the source.
fn round_trip(profile: Profile, width: usize, height: usize, qp: u8, frames: usize) -> (Vec<u8>, f64) {
	let mut config = Config::new(width as u32, height as u32, (30, 1));
	config.rate = Rate::Quantizer(qp);
	config.profile = profile;
	let mut encoder = Encoders::new(config).unwrap();
	let mut rng = Rng::new(width as u64 * 1000 + height as u64 + u64::from(qp));
	let mut stream = Vec::new();
	let mut want = Vec::new();
	let mut worst = f64::INFINITY;
	for n in 0..frames {
		let frame = Frame::new(width, height, n, &mut rng);
		encoder.encode(frame.planes(), true, &mut stream).unwrap();
		let recon = encoder.reconstruction();
		assert_eq!((recon.width(), recon.height(), recon.tag()), (width, height, n as u64));
		want.push(samples(recon.planes()));
		worst = worst.min(psnr(&samples(frame.planes()), want.last().unwrap()));
	}
	let mut decoder = Decoder::new();
	let mut got = Vec::new();
	let mut rest = &stream[..];
	while let Some(nal) = crate::split_annex_b(&mut rest, stream.len()).unwrap() {
		decoder
			.unit(0)
			.finish_with(nal)
			.unwrap_or_else(|err| panic!("{width}x{height} at QP {qp}: {err}"));
		while let Some(picture) = decoder.next_picture() {
			got.push(samples(picture.planes()));
		}
	}
	// Picture order count type 2 lets the decoder output each picture at its last macroblock,
	// so none waits for the flush.
	assert_eq!(got.len(), frames, "{width}x{height} at QP {qp}: pictures held back");
	assert_eq!(decoder.flush(), None);
	assert!(decoder.next_picture().is_none());
	for (n, (want, got)) in want.iter().zip(&got).enumerate() {
		assert!(
			want == got,
			"{width}x{height} at QP {qp}: frame {n} differs from the reconstruction"
		);
	}
	(stream, worst)
}

/// Every QP and a range of sizes, cropped ones and ones with fewer rows or columns than threads
/// included, decode to the reconstruction, and
/// quality falls as QP rises.
#[test]
fn decodes_to_the_reconstruction() {
	for profile in PROFILES {
		let mut last = f64::INFINITY;
		let mut last_len = usize::MAX;
		for qp in [0, 8, 16, 24, 32, 40, 51] {
			let (stream, quality) = round_trip(profile, 64, 48, qp, 3);
			assert!(quality <= last + 0.01, "QP {qp}: {quality:.2} dB after {last:.2}");
			assert!(
				stream.len() <= last_len,
				"QP {qp}: {} bytes after {last_len}",
				stream.len()
			);
			last = quality;
			last_len = stream.len();
			if qp <= 24 {
				assert!(quality > 35.0, "QP {qp}: {quality:.2} dB");
			}
		}
		for (width, height) in [
			(16, 16),
			(2, 2),
			(18, 34),
			(100, 66),
			(176, 144),
			(256, 16),
			(32, 160),
			(256, 144),
		] {
			round_trip(profile, width, height, 28, 2);
		}
	}
}

/// At QP 0, noise needs more bits than a macroblock may take, so `I_PCM` codes it, losslessly.
#[test]
fn pcm_codes_what_overflows() {
	for profile in PROFILES {
		let mut config = Config::new(32, 32, (30, 1));
		config.rate = Rate::Quantizer(0);
		config.profile = profile;
		let mut encoder = Encoders::new(config).unwrap();
		let mut rng = Rng::new(9);
		let planes = [1024, 256, 256].map(|len| (0..len).map(|_| rng.below(256) as u8).collect());
		let frame = Frame {
			width: 32,
			height: 32,
			planes,
		};
		let mut out = Vec::new();
		encoder.encode(frame.planes(), false, &mut out).unwrap();
		let recon = encoder.reconstruction();
		assert_eq!(samples(recon.planes()), samples(frame.planes()));
	}
}

/// The pass that codes a picture again, should a row misjudge a macroblock's bits, decodes to its reconstruction,
/// with `I_PCM` macroblocks among others in both picture types.
#[test]
fn exact_pass_decodes() {
	let (width, height) = (128, 96);
	for qp in [0, 6, 12, 28] {
		let mut config = Config::new(width as u32, height as u32, (30, 1));
		config.rate = Rate::Quantizer(qp);
		config.profile = Profile::Main;
		config.threads = NonZeroUsize::new(4).unwrap();
		let mut encoder = Encoder::new(config).unwrap();
		let mut decoder = Decoder::new();
		let mut rng = Rng::new(qp.into());
		for n in 0..4 {
			let frame = Frame::new(width, height, n, &mut rng);
			let src = Source::new(frame.planes(), (width, height)).unwrap();
			let mut au = Vec::new();
			let coded = encoder.attempt_single(
				src.as_view(),
				n == 0,
				n as u32,
				qp,
				&[],
				None,
				if n == 0 {
					&Marking::Idr(false, false)
				} else {
					&Marking::Sliding
				},
				true,
				f64::INFINITY,
				&[],
				&mut au,
			);
			assert!(coded.is_ok());
			encoder.pic.as_mut().unwrap().extend();
			encoder.frames += 1;
			let mut rest = au.as_slice();
			while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
				decoder.unit(n as u64).finish_with(nal).unwrap();
			}
			let got = decoder.next_picture().unwrap();
			let want = encoder.reconstruction();
			assert!(samples(got.planes()) == samples(want.planes()), "QP {qp}, frame {n}");
		}
	}
}

/// The parameter sets signal each profile's tools, Constrained Baseline unless asked, and Main's save bits.
#[test]
fn signals_the_profile() {
	use crate::{Parser, Unit};
	assert_eq!(Config::new(64, 64, (30, 1)).profile, Profile::ConstrainedBaseline);
	let clip = clip("pan", 160, 96, 4);
	let sizes = PROFILES.map(|profile| {
		let mut config = Config::new(160, 96, (30, 1));
		config.profile = profile;
		let level = config.level().unwrap();
		let mut encoder = Encoder::new(config).unwrap();
		let mut stream = Vec::new();
		for frame in &clip {
			encoder.encode(frame.planes(), false, &mut stream).unwrap();
		}
		let mut parser = Parser::new(usize::MAX);
		let mut rest = stream.as_slice();
		let Some(Unit::Sps { sps, .. }) = parser.next(&mut rest).unwrap() else {
			panic!("missing SPS");
		};
		let Some(Unit::Pps { pps, .. }) = parser.next(&mut rest).unwrap() else {
			panic!("missing PPS");
		};
		let want = match profile {
			Profile::ConstrainedBaseline => (syntax::Profile::Baseline, 0xc0),
			Profile::Main => (syntax::Profile::Main, 0x40),
			Profile::High => (syntax::Profile::High, 0),
		};
		assert_eq!((sps.profile, sps.constraint_flags), want);
		assert_eq!(sps.level, level);
		assert_eq!(pps.entropy_coding_mode, profile != Profile::ConstrainedBaseline);
		assert_eq!(pps.transform_8x8_mode, profile == Profile::High);
		stream.len()
	});
	assert!(sizes[1] < sizes[0] && sizes[2] < sizes[1], "{sizes:?}");
}

/// Noise among still macroblocks at QP 0: `I_PCM` in P pictures, after skip runs that cross rows,
/// decodes to the reconstruction.
#[test]
fn pcm_after_skips() {
	for profile in PROFILES {
		let (width, height) = (144, 128);
		let mut config = Config::new(width as u32, height as u32, (30, 1));
		config.rate = Rate::Quantizer(0);
		config.profile = profile;
		let mut encoder = Encoders::new(config).unwrap();
		let mut decoder = Decoder::new();
		let mut rng = Rng::new(3);
		let mut frame = Frame::new(width, height, 0, &mut rng);
		for plane in &mut frame.planes {
			plane.fill(128);
		}
		for n in 0..24 {
			// The first frame, all still, starts the sequence.
			let noisy: Vec<_> = (0..n.min(4)).map(|_| rng.below(9 * 8) as usize).collect();
			for (i, plane) in frame.planes.iter_mut().enumerate() {
				let size = if i == 0 { 16 } else { 8 };
				for &mb in &noisy {
					for row in 0..size {
						let start = (mb / 9 * size + row) * 9 * size + mb % 9 * size;
						plane[start..start + size].fill_with(|| rng.next() as u8);
					}
				}
			}
			let mut au = Vec::new();
			encoder.encode(frame.planes(), false, &mut au).unwrap();
			let mut rest = au.as_slice();
			while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
				decoder.unit(n).finish_with(nal).unwrap();
			}
			let got = decoder.next_picture().unwrap();
			let got = samples(got.planes());
			assert!(got == samples(frame.planes()), "frame {n} is not lossless");
		}
	}
}

#[test]
fn video_signal_in_each_sps() {
	let frame = Frame::new(32, 32, 0, &mut Rng::new(1));
	let config = Config::new(32, 32, (30, 1));
	assert_eq!(config.video_signal, None);
	for signal in [
		None,
		Some(Signal::LIMITED_BT709),
		Some(Signal {
			full_range: true,
			colour: Some(ColourDescription {
				primaries: ColourPrimaries::Bt2020,
				transfer: TransferCharacteristics::Smpte2084,
				matrix: MatrixCoefficients::Bt2020Cl,
			}),
		}),
		Some(Signal::FULL_RANGE),
	] {
		let mut encoder = Encoder::new(Config {
			video_signal: signal,
			..config
		})
		.unwrap();
		let mut out = Vec::new();
		encoder.encode(frame.planes(), true, &mut out).unwrap();
		let nal = crate::split_annex_b(&mut out.as_slice(), out.len()).unwrap().unwrap();
		let parsed = Sps::parse(nal, out.len()).unwrap().vui.unwrap().video_signal;
		assert_eq!(parsed, signal.map(Into::into));
		if let Some(signal) = signal {
			assert_eq!(parsed.unwrap().video_format, 5);
			assert_eq!(parsed.unwrap().full_range, signal.full_range);
		}
	}
}

#[test]
fn rejects_reserved_colour_codes() {
	for code in [0, 3, 13, 255] {
		assert!(ColourPrimaries::try_from(code).is_err());
	}
	for code in [0, 3, 19, 255] {
		assert!(TransferCharacteristics::try_from(code).is_err());
	}
	for code in [0, 3, 15, 255] {
		assert!(MatrixCoefficients::try_from(code).is_err());
	}
	assert!(
		ColourDescription::try_from(crate::Colour {
			primaries: 1,
			transfer: 1,
			matrix: 0
		})
		.is_err()
	);
}

#[test]
fn refuses_bad_configs() {
	let check = |width, height, fps, rate, expected| {
		let mut config = Config::new(width, height, fps);
		config.rate = rate;
		assert_eq!(config.level(), Err(expected));
		assert_eq!(Encoder::new(config).err(), Some(expected));
	};
	check(64, 64, (30, 1), Rate::Quantizer(52), Error::Range);
	check(64, 64, (0, 1), Rate::Quantizer(26), Error::Range);
	check(64, 64, (30, 0), Rate::Quantizer(26), Error::Range);
	check(64, 64, (1 << 31, 1 << 31), Rate::Quantizer(26), Error::Range);
	check(64, 64, (u32::MAX, 1), Rate::Quantizer(26), Error::Range);
	check(0, 64, (30, 1), Rate::Quantizer(26), Error::Range);
	check(64, 0, (30, 1), Rate::Quantizer(26), Error::Range);
	check(63, 64, (30, 1), Rate::Quantizer(26), Error::Range);
	check(64, 63, (30, 1), Rate::Quantizer(26), Error::Range);
	check(1 << 16, 16, (30, 1), Rate::Quantizer(26), Error::Level);
	check(u32::MAX - 1, u32::MAX - 1, (30, 1), Rate::Quantizer(26), Error::Level);
	check(1280, 720, (301, 1), Rate::Quantizer(26), Error::Level);
	check(
		1280,
		720,
		(30, 1),
		Rate::Constant {
			bitrate: NonZeroU32::new(800_000_001).unwrap(),
		},
		Error::Level,
	);
	let mut encoder = Encoders::new(Config::new(32, 32, (30, 1))).unwrap();
	let small = Frame::new(16, 16, 0, &mut Rng::new(1));
	assert_eq!(
		encoder.encode(small.planes(), false, &mut Vec::new()),
		Err(Error::Range)
	);
	let frame = Frame::new(32, 32, 0, &mut Rng::new(1));
	let mut wide = frame.planes();
	wide.y.stride = usize::MAX;
	assert_eq!(encoder.encode(wide, false, &mut Vec::new()), Err(Error::Range));
}

/// Levels follow the frame size, rate, bitrate, and worst-case NAL bounds, and `Config::level`
/// agrees with `Encoder::new`.
#[test]
fn picks_levels() {
	let check = |width, height, fps, rate, expected| {
		let mut config = Config::new(width, height, fps);
		config.rate = rate;
		assert_eq!(config.level(), Ok(expected));
		assert_eq!(Encoder::new(config).unwrap().sps.level, expected);
	};
	check(64, 64, (30, 1), Rate::Quantizer(26), Level::L1);
	// Worst-case NAL size bumps 43+ macroblocks past level 1's 26,250-byte MaxCPB even when frame
	// size (<= 99) and macroblock rate (<= 1,485) fit level 1.
	check(112, 96, (15, 1), Rate::Quantizer(26), Level::L1);
	check(176, 144, (15, 1), Rate::Quantizer(26), Level::L1_1);
	// Non-multiple-of-16 even dimensions round up to macroblocks.
	check(114, 96, (15, 1), Rate::Quantizer(26), Level::L1_1);
	// 1280x720@30 fits level 3.1 by MaxFS and MaxMBPS, but worst-case NAL size requires level 3.2.
	check(1280, 720, (30, 1), Rate::Quantizer(26), Level::L3_2);
	check(1280, 720, (60, 1), Rate::Quantizer(26), Level::L3_2);
	check(1920, 1080, (30, 1), Rate::Quantizer(26), Level::L4_1);
	check(1920, 1080, (60, 1), Rate::Quantizer(26), Level::L4_2);
	// Past 172 frames a second, A.3.1's fR allows only level 6 and up.
	check(1280, 720, (172, 1), Rate::Quantizer(26), Level::L5_1);
	check(1280, 720, (240, 1), Rate::Quantizer(26), Level::L6);
	assert_eq!(Config::new(1280, 720, (301, 1)).level(), Err(Error::Level));
	// A bitrate past MaxBR, and its one-second buffer past MaxCPB, raise the level.
	let variable = |bits| Rate::Variable {
		bitrate: NonZeroU32::new(bits).unwrap(),
	};
	let constant = |bits| Rate::Constant {
		bitrate: NonZeroU32::new(bits).unwrap(),
	};
	check(64, 64, (30, 1), variable(64_000), Level::L1);
	check(64, 64, (30, 1), variable(64_001), Level::L1_1);
	check(64, 64, (30, 1), constant(64_001), Level::L1_1);
	check(1280, 720, (30, 1), variable(20_000_000), Level::L3_2);
	check(1280, 720, (30, 1), variable(20_000_001), Level::L4_1);
	check(1280, 720, (30, 1), constant(800_000_000), Level::L6_2);
	let mut config = Config::new(1280, 720, (30, 1));
	config.rate = constant(800_000_001);
	assert_eq!(config.level(), Err(Error::Level));
	config.rate = Rate::Constant {
		bitrate: NonZeroU32::MAX,
	};
	assert_eq!(config.level(), Err(Error::Level));
	assert_eq!(Encoder::new(config).err(), Some(Error::Level));
}

/// A seeded sequence of holds, horizontal pans and scene changes. The long first
/// run crosses frame_num wrap before two adjacent IDRs reset it.
#[test]
fn requested_keys_and_predictions() {
	for profile in PROFILES {
		use crate::{Marking, Parser, Unit};
		for seed in 0..24 {
			let mut rng = Rng::new(seed);
			let (width, height) = (2 + 2 * rng.below(32) as usize, 2 + 2 * rng.below(24) as usize);
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.rate = Rate::Quantizer(rng.below(52) as u8);
			config.profile = profile;
			let mut encoder = Encoders::new(config).unwrap();
			let mut decoder = Decoder::new();
			let mut parser = Parser::new(usize::MAX);
			let mut frame = Frame::new(width, height, 0, &mut rng);
			let mut last_key = 0;
			let mut id = 0;
			for n in 0..32 {
				let key = match n {
					1..=17 => false,
					18 | 19 => true,
					_ => rng.below(4) == 0,
				};
				match rng.below(3) {
					0 => {}
					1 => {
						for (i, plane) in frame.planes.iter_mut().enumerate() {
							let shift = usize::from(i > 0);
							for row in plane.chunks_exact_mut(width >> shift) {
								row.rotate_left(2 >> shift);
							}
						}
					}
					_ => {
						for plane in &mut frame.planes {
							for pixel in plane {
								*pixel = rng.next() as u8;
							}
						}
					}
				}
				let mut au = Vec::new();
				let encoded = encoder.encode(frame.planes(), key, &mut au).unwrap();
				let idr = n == 0 || key;
				let mut rest = au.as_slice();
				if idr {
					last_key = n;
					assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Sps { .. })));
					assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Pps { .. })));
				}
				let Some(Unit::Slice { nal, header, sps, .. }) = parser.next(&mut rest).unwrap() else {
					panic!("missing slice");
				};
				assert!(rest.is_empty());
				assert_eq!(encoded.keyframe, nal.type_ == NaluType::SliceIdr);
				assert_eq!(sps.max_num_ref_frames, 1);
				assert!(!sps.gaps_in_frame_num_allowed);
				let restriction = sps.vui.as_ref().unwrap().restriction.unwrap();
				assert_eq!(restriction.max_dec_frame_buffering, 1);
				assert_ne!(nal.ref_idc, 0);
				assert_eq!(header.frame_num, (n - last_key) % 16);
				if idr {
					assert_eq!(nal.type_, NaluType::SliceIdr);
					assert_eq!(header.slice_type, SliceType::I);
					assert_eq!(header.idr_pic_id, Some(id));
					id ^= 1;
				} else {
					assert_eq!(nal.type_, NaluType::Slice);
					assert_eq!(header.slice_type, SliceType::P);
					assert_eq!(header.marking, Some(Marking::Sliding));
					assert_eq!(header.num_ref_idx_l0_active, 1);
				}
				let unit = decoder.decode_access_unit(&au, n.into()).unwrap();
				assert_eq!((unit.picture, unit.lost, unit.abandoned), (true, None, None));
				let got = decoder.next_picture().unwrap();
				let want = encoder.reconstruction();
				assert_eq!((got.tag(), want.tag()), (u64::from(n), u64::from(n)));
				assert_eq!(samples(got.planes()), samples(want.planes()), "seed {seed}, frame {n}");
				assert!(decoder.next_picture().is_none());
			}
		}
	}
}

#[test]
fn multi_reference_round_trip() {
	use crate::{Parser, Unit};
	for profile in [Profile::ConstrainedBaseline, Profile::Main] {
		let (width, height) = (64, 48);
		let mut config = Config::new(width, height, (30, 1));
		config.profile = profile;
		config.max_num_ref_frames = 16;
		let mut encoder = Encoder::new(config).unwrap();
		let mut decoder = Decoder::new();
		let mut parser = Parser::new(usize::MAX);
		let mut rng = Rng::new(17);
		let mut frame = Frame::new(width as usize, height as usize, 0, &mut rng);
		for n in 0u64..34 {
			if n > 0 {
				for row in frame.planes[0].chunks_exact_mut(width as usize) {
					row.rotate_left((n % 3) as usize);
				}
			}
			let mut au = Vec::new();
			encoder.encode(frame.planes(), false, &mut au).unwrap();
			let mut rest = au.as_slice();
			while let Some(unit) = parser.next(&mut rest).unwrap() {
				if let Unit::Slice { header, sps, .. } = unit
					&& n > 1
				{
					assert!(sps.gaps_in_frame_num_allowed);
					assert!(header.num_ref_idx_l0_active >= 2);
				}
			}
			assert!(rest.is_empty());
			let unit = decoder.decode_access_unit(&au, n).unwrap();
			assert_eq!(
				(unit.picture, unit.lost),
				(true, None),
				"profile {profile:?}, frame {n}"
			);
			let got_picture = decoder
				.next_picture()
				.unwrap_or_else(|| panic!("missing profile {profile:?}, frame {n}"));
			let got = samples(got_picture.planes());
			let want = samples(encoder.reconstruction().planes());
			assert_eq!(got, want, "profile {profile:?}, frame {n}");
		}
	}
}

#[test]
fn long_term_recovery_after_dropped_frames() {
	use crate::{Marking, Mmco, Modification, Parser, Unit};
	let (width, height) = (64, 48);
	let mut config = Config::new(width, height, (30, 1));
	config.max_num_ref_frames = 3;
	let mut encoder = Encoder::new(config).unwrap();
	let mut rng = Rng::new(29);
	let mut frame = Frame::new(width as usize, height as usize, 0, &mut rng);
	let slot = LongTermSlot::new(0).unwrap();
	let next_slot = LongTermSlot::new(1).unwrap();
	let mut token = None;
	let mut access_units = Vec::new();
	let mut expected = Vec::new();
	for n in 0..=8u64 {
		if n > 0 {
			for row in frame.planes[0].chunks_exact_mut(width as usize) {
				row.rotate_left(1);
			}
		}
		let control = match n {
			1 => FrameControl::MarkLongTerm(slot),
			4 => FrameControl::Recover(token.expect("marked token")),
			5 => FrameControl::MarkLongTerm(next_slot),
			_ => FrameControl::Normal,
		};
		let mut au = Vec::new();
		encoder.encode_control(frame.planes(), control, &mut au).unwrap();
		if n == 1 {
			token = encoder.long_term(slot);
		}
		expected.push(samples(encoder.reconstruction().planes()));
		access_units.push(au);
	}

	let mut parser = Parser::new(usize::MAX);
	let mut header = |au: &[u8]| {
		let mut rest = au;
		loop {
			match parser.next(&mut rest).unwrap() {
				Some(Unit::Slice { header, .. }) => return header.clone(),
				Some(_) => {}
				None => panic!("missing slice"),
			}
		}
	};
	let _ = header(&access_units[0]);
	let marked = header(&access_units[1]);
	assert_eq!(
		marked.marking,
		Some(Marking::Adaptive(vec![Mmco::MaxLong(3), Mmco::CurrentToLong(0)]))
	);
	let recovered = header(&access_units[4]);
	assert_eq!(recovered.modification_l0, Some(vec![Modification { idc: 2, value: 0 }]));
	assert_eq!(recovered.num_ref_idx_l0_active, 1);
	assert_eq!(recovered.marking, Some(Marking::Adaptive(vec![Mmco::ForgetAll])));
	let marked_again = header(&access_units[5]);
	assert_eq!(marked_again.frame_num, 1);
	assert_eq!(
		marked_again.marking,
		Some(Marking::Adaptive(vec![Mmco::MaxLong(3), Mmco::CurrentToLong(1)]))
	);
	assert!(header(&access_units[8]).num_ref_idx_l0_active >= 2);

	// A receiver that got every frame must still decode every picture after the long-term mark.
	let mut complete = Decoder::new();
	for (n, au) in access_units.iter().enumerate() {
		let unit = complete.decode_access_unit(au, n as u64).unwrap();
		assert_eq!((unit.picture, unit.lost), (true, None), "complete frame {n}");
		let got = complete.next_picture().expect("complete decoded frame");
		assert_eq!(samples(got.planes()), expected[n], "complete frame {n}");
	}

	let mut decoder = Decoder::new();
	for n in [0usize, 1, 4, 5, 6, 7, 8] {
		let unit = decoder.decode_access_unit(&access_units[n], n as u64).unwrap();
		assert_eq!((unit.picture, unit.lost), (true, None), "frame {n}");
		let got = decoder.next_picture().expect("decoded frame");
		assert_eq!(samples(got.planes()), expected[n], "recovered frame {n}");
	}
}

#[test]
fn long_term_idr_signals_slot_zero() {
	use crate::{Marking, Parser, Unit};
	let mut config = Config::new(32, 16, (30, 1));
	config.max_num_ref_frames = 3;
	let mut encoder = Encoder::new(config).unwrap();
	let frame = Frame::new(32, 16, 0, &mut Rng::new(31));
	let slot = LongTermSlot::new(0).unwrap();
	let mut au = Vec::new();
	encoder
		.encode_control(frame.planes(), FrameControl::MarkLongTerm(slot), &mut au)
		.unwrap();
	let mut parser = Parser::new(usize::MAX);
	let mut rest = au.as_slice();
	while let Some(unit) = parser.next(&mut rest).unwrap() {
		if let Unit::Slice { header, .. } = unit {
			assert_eq!(header.marking, Some(Marking::Idr(false, true)));
			return;
		}
	}
	panic!("missing IDR slice");
}

#[test]
fn full_long_term_buffer_refuses_a_normal_frame() {
	let mut config = Config::new(32, 16, (30, 1));
	config.max_num_ref_frames = 1;
	let mut encoder = Encoder::new(config).unwrap();
	let frame = Frame::new(32, 16, 0, &mut Rng::new(32));
	let slot = LongTermSlot::new(0).unwrap();
	let mut au = Vec::new();
	encoder
		.encode_control(frame.planes(), FrameControl::MarkLongTerm(slot), &mut au)
		.unwrap();
	let next = Frame::new(32, 16, 1, &mut Rng::new(33));
	let before = encoder.reconstruction().tag();
	assert_eq!(encoder.encode(next.planes(), false, &mut au), Err(Error::Reference));
	assert_eq!(encoder.reconstruction().tag(), before);
}

#[test]
fn rejected_dpb_store_preserves_output_and_rate_control() {
	let mut config = Config::new(32, 16, (30, 1));
	config.max_num_ref_frames = 2;
	config.rate = Rate::Constant {
		bitrate: NonZeroU32::new(30_000).unwrap(),
	};
	let mut rng = Rng::new(32);
	let first = Frame::new(32, 16, 0, &mut rng);
	let next = Frame::new(32, 16, 1, &mut rng);
	let encode = |reject| {
		let mut encoder = Encoder::new(config).unwrap();
		let mut out = Vec::new();
		encoder.encode(first.planes(), false, &mut out).unwrap();
		if reject {
			// Force a duplicate short-term frame number with space left in the DPB.
			let before = out.clone();
			encoder.frame_num = 0;
			assert_eq!(encoder.encode(next.planes(), false, &mut out), Err(Error::Reference));
			assert_eq!(out, before);
			encoder.frame_num = 1;
		}
		encoder.encode(next.planes(), false, &mut out).unwrap();
		out
	};
	assert_eq!(encode(true), encode(false));
}

#[test]
fn marks_after_an_idr_long_term_frame_raise_the_limit() {
	use crate::{Marking, Mmco, Parser, Unit};
	let mut config = Config::new(32, 16, (30, 1));
	config.max_num_ref_frames = 3;
	let mut encoder = Encoder::new(config).unwrap();
	let mut frame = Frame::new(32, 16, 0, &mut Rng::new(34));
	let slot0 = LongTermSlot::new(0).unwrap();
	let slot1 = LongTermSlot::new(1).unwrap();
	let mut units = Vec::new();
	for control in [
		FrameControl::MarkLongTerm(slot0),
		FrameControl::Normal,
		FrameControl::MarkLongTerm(slot1),
	] {
		let mut au = Vec::new();
		encoder.encode_control(frame.planes(), control, &mut au).unwrap();
		units.push(au);
		for row in frame.planes[0].as_chunks_mut::<32>().0 {
			row.rotate_left(1);
		}
	}
	let mut parser = Parser::new(usize::MAX);
	for (index, au) in units.iter().enumerate() {
		let mut rest = au.as_slice();
		while let Some(unit) = parser.next(&mut rest).unwrap() {
			if index == 2
				&& let Unit::Slice { header, .. } = unit
			{
				assert_eq!(
					header.marking,
					Some(Marking::Adaptive(vec![Mmco::MaxLong(3), Mmco::CurrentToLong(1)]))
				);
				return;
			}
		}
	}
	panic!("missing mark slice");
}

/// Encodes a pan by each control in turn. Checks that its stream decodes to the reconstruction, both whole and without
/// the access units in `lost`, and that no reference shares its `frame_num` with a short-term one (7.4.3). Returns each
/// access unit's marking.
fn controlled(config: Config, controls: &[FrameControl], lost: std::ops::Range<usize>) -> Vec<crate::Marking> {
	use crate::{Parser, Unit};
	let (width, height) = (config.width as usize, config.height as usize);
	let mut encoder = Encoder::new(config).unwrap();
	let mut frame = Frame::new(width, height, 0, &mut Rng::new(41));
	let mut parser = Parser::new(usize::MAX);
	let (mut complete, mut lossy) = (Decoder::new(), Decoder::new());
	let mut markings = Vec::new();
	for (n, &control) in controls.iter().enumerate() {
		// Each slot's latest token, whatever the script's placeholder holds.
		let control = match control {
			FrameControl::Recover(token) => FrameControl::Recover(encoder.long_term(token.slot).unwrap()),
			control => control,
		};
		let mut au = Vec::new();
		encoder.encode_control(frame.planes(), control, &mut au).unwrap();
		let mut rest = au.as_slice();
		while let Some(unit) = parser.next(&mut rest).unwrap() {
			if let Unit::Slice { header, .. } = unit {
				markings.push(header.marking.clone().unwrap());
			}
		}
		let mut numbers: Vec<_> = encoder.short_term().collect();
		let next = encoder.frame_num;
		assert!(!numbers.contains(&next), "frame {n} leaves a reference {next}");
		numbers.sort_unstable();
		assert!(numbers.is_sorted_by(|a, b| a < b), "frame {n}: {numbers:?}");
		let want = samples(encoder.reconstruction().planes());
		for (name, decoder) in [("complete", &mut complete), ("lossy", &mut lossy)] {
			if name == "lossy" && lost.contains(&n) {
				continue;
			}
			let unit = decoder.decode_access_unit(&au, n as u64).unwrap();
			assert_eq!((unit.picture, unit.lost), (true, None), "{name} frame {n}");
			let got = decoder.next_picture().expect("a decoded frame");
			assert!(samples(got.planes()) == want, "{name} frame {n} differs");
		}
		for (i, plane) in frame.planes.iter_mut().enumerate() {
			let shift = usize::from(i > 0);
			for row in plane.chunks_exact_mut(width >> shift) {
				row.rotate_left(2 >> shift);
			}
		}
	}
	markings
}

/// Long-term marks don't slide the window, so a short-term reference stays until `frame_num` comes round to its own.
/// The picture before forgets it, whether that marks a long-term one itself or not, and the sliding window goes on.
#[test]
fn short_references_expire_before_their_number_returns() {
	use crate::{Marking, Mmco};
	let mark = FrameControl::MarkLongTerm(LongTermSlot::new(0).unwrap());
	for normal in [false, true] {
		for references in 2..=16 {
			let mut config = Config::new(32, 32, (30, 1));
			config.max_num_ref_frames = references;
			let wrap = if references == 16 { 32 } else { 16 };
			let mut controls = vec![mark; 3 * wrap];
			controls[0] = FrameControl::Normal;
			if normal {
				controls[wrap - 1] = FrameControl::Normal;
			}
			controls.extend([FrameControl::Normal; 20]);
			let markings = controlled(config, &controls, 0..0);
			// Frame 0 has number 0, which frame `wrap` takes again.
			let forget = Mmco::ForgetShort(wrap as u32 - 2);
			let want = if normal {
				vec![forget]
			} else {
				vec![forget, Mmco::CurrentToLong(0)]
			};
			assert_eq!(markings[wrap - 1], Marking::Adaptive(want), "{references} references");
		}
	}
}

/// `RefPicList0` is in the order of `FrameNumWrap` (8.2.4.2.1) among short-term references on both sides of a wrap.
#[test]
fn references_stay_in_order_past_a_wrap() {
	let mark = FrameControl::MarkLongTerm(LongTermSlot::new(1).unwrap());
	for profile in PROFILES {
		for references in [3, 4, 15] {
			let mut config = Config::new(64, 48, (30, 1));
			config.profile = profile;
			config.max_num_ref_frames = references;
			// Short-term references at 0, 1, 12 and 16, and so on, among long-term marks.
			let controls: Vec<_> = (0..56)
				.map(|n| {
					if [0, 1, 12].contains(&(n % 16)) || n > 48 {
						FrameControl::Normal
					} else {
						mark
					}
				})
				.collect();
			controlled(config, &controls, 0..0);
		}
	}
}

/// A receiver that lost the picture that forgets an expiring reference still recovers.
#[test]
fn recovery_after_losing_an_expiry() {
	let slot = LongTermSlot::new(1).unwrap();
	let token = LongTermReference { slot, tag: 0 };
	for (first, count) in [(13, 2), (13, 4), (15, 1), (15, 2), (15, 4), (15, 20)] {
		for references in [3, 4, 16] {
			let mut config = Config::new(32, 32, (30, 1));
			config.max_num_ref_frames = references;
			let wrap = if references == 16 { 32 } else { 16 };
			let first = first + wrap - 16;
			let mut controls = vec![FrameControl::MarkLongTerm(slot); first];
			controls[0] = FrameControl::Normal;
			controls.extend(vec![FrameControl::Normal; count]);
			controls.push(FrameControl::Recover(token));
			controls.extend([FrameControl::Normal; 4]);
			controlled(config, &controls, first..first + count);
		}
	}
}

/// Read the actual skip run and first motion difference. Reconstruction alone
/// would also pass for a P slice filled with intra macroblocks.
#[test]
fn skip_and_pan() {
	use crate::{BitReader, Parser, Unit, split_annex_b, unescape};
	let mut encoder = Encoders::new(Config::new(32, 16, (30, 1))).unwrap();
	let mut frame = Frame::new(32, 16, 0, &mut Rng::new(0));
	for plane in &mut frame.planes {
		plane.fill(128);
	}
	let mut parser = Parser::new(usize::MAX);
	let mut send = |frame: &Frame, key| {
		let mut au = Vec::new();
		encoder.encode(frame.planes(), key, &mut au).unwrap();
		let mut rest = au.as_slice();
		while let Some(nal) = split_annex_b(&mut rest, au.len()).unwrap() {
			if let Unit::Slice { header, .. } = parser.parse(nal).unwrap() {
				return (unescape(&nal[1..], au.len()).unwrap(), header.header_bit_size - 8);
			}
		}
		panic!("missing slice");
	};
	fn data((rbsp, offset): &(Vec<u8>, usize)) -> BitReader<'_> {
		let mut bits = BitReader::rbsp(rbsp).unwrap();
		bits.skip_bits(*offset).unwrap();
		bits
	}
	send(&frame, false);
	let still = send(&frame, false);
	let mut bits = data(&still);
	assert_eq!(bits.read_ue().unwrap(), 2);
	assert!(!bits.more_data());
	for c in [1, 2] {
		frame.planes[c].fill(200);
		assert_eq!(data(&send(&frame, false)).read_ue().unwrap(), 0, "plane {c} changed");
	}
	for (i, pixel) in frame.planes[0].iter_mut().enumerate() {
		*pixel = ((i % 32) * 7 + (i / 32) * 13) as u8;
	}
	send(&frame, true);
	for row in frame.planes[0].as_chunks_mut::<32>().0 {
		row.rotate_left(1);
	}
	let pan = send(&frame, false);
	let mut bits = data(&pan);
	assert_eq!(bits.read_ue().unwrap(), 0);
	assert_eq!(bits.read_ue().unwrap(), 0, "P_L0_16x16");
	assert_eq!([bits.read_se().unwrap(), bits.read_se().unwrap()], [4, 0]);
}

/// A clip the rate tests code: `frames` frames of `width` by `height`, still, panning, noise, or
/// cutting from still to noise a third of the way in, past what the rate's model has seen.
fn clip(kind: &str, width: usize, height: usize, frames: usize) -> Vec<Frame> {
	let mut rng = Rng::new(7);
	let mut frame = Frame::new(width, height, 0, &mut rng);
	(0..frames)
		.map(|n| {
			match kind {
				"still" => {}
				"cut" if n < frames / 3 => {}
				"pan" => {
					for (i, plane) in frame.planes.iter_mut().enumerate() {
						let shift = usize::from(i > 0);
						for row in plane.chunks_exact_mut(width >> shift) {
							row.rotate_left(2 >> shift);
						}
					}
				}
				_ => {
					for plane in &mut frame.planes {
						plane.fill_with(|| rng.next() as u8);
					}
				}
			}
			Frame {
				width,
				height,
				planes: frame.planes.clone(),
			}
		})
		.collect()
}

/// Both bitrate modes over the `kind` of [`clip`], with a key frame requested midway:
/// every picture decodes to the reconstruction, a higher bitrate codes at lower QPs, and the
/// constant mode's one-second buffer, replayed here from the stream alone, overflows only at
/// QP 51.
fn rate_control(kind: &str) {
	for profile in PROFILES {
		rate_control_of(kind, profile);
	}
}

fn rate_control_of(kind: &str, profile: Profile) {
	use crate::{Parser, Unit};
	let (width, height, frames) = (160, 96, 60);
	let clip = clip(kind, width, height, frames);
	// At one frame a second, each frame's budget is all the room the buffer has left, so a
	// frame the model underestimates overflows unless it is coded again.
	for (constant, fps) in [(false, 30), (true, 30), (true, 1)] {
		let (mut first, mut last) = (None, i32::MAX);
		for bitrate in [100_000, 400_000, 1_600_000] {
			let bitrate = NonZeroU32::new(bitrate).unwrap();
			let mut config = Config::new(width as u32, height as u32, (fps, 1));
			config.rate = if constant {
				Rate::Constant { bitrate }
			} else {
				Rate::Variable { bitrate }
			};
			config.profile = profile;
			let mut encoder = if kind == "cut" && constant && fps == 1 && bitrate.get() == 100_000 {
				RateEncoder::Many(Box::new(Encoders::new(config).unwrap()))
			} else {
				RateEncoder::One(Box::new(Encoder::new(config).unwrap()))
			};
			let mut parser = Parser::new(usize::MAX);
			let mut decoder = Decoder::new();
			let (buffer, drain) = (f64::from(bitrate.get()), f64::from(bitrate.get()) / f64::from(fps));
			let mut fill = 0.0;
			let mut qps = 0;
			for (n, frame) in clip.iter().enumerate() {
				let mut au = Vec::new();
				encoder.encode(frame.planes(), n == frames / 2, &mut au).unwrap();
				let bits = 8 * au.len();
				let mut rest = au.as_slice();
				let mut qp = None;
				while let Some(unit) = parser.next(&mut rest).unwrap() {
					if let Unit::Slice { header, .. } = unit {
						qp = Some(header.slice_qp);
					}
				}
				let qp = qp.unwrap();
				if constant {
					assert!(
						fill + bits as f64 <= buffer || qp == 51,
						"{kind} at {bitrate}: frame {n} overflows the buffer at QP {qp}"
					);
				}
				// The encoder forgives what a picture at QP 51 adds past the buffer.
				let next = (fill + bits as f64 - drain).max(0.0);
				fill = if qp == 51 { next.min(fill.max(buffer)) } else { next };
				qps += qp;

				let mut rest = au.as_slice();
				while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
					decoder.unit(n as u64).finish_with(nal).unwrap();
				}
				let got = decoder.next_picture().unwrap();
				let want = encoder.reconstruction();
				assert!(
					samples(got.planes()) == samples(want.planes()),
					"{kind} at {bitrate}: frame {n} differs from the reconstruction"
				);
			}
			// A higher rate never raises the QPs, and every clip needs more bits than the lowest
			// rate gives at QP 0, so the highest lowers them.
			assert!(
				qps <= last,
				"{kind} at {bitrate}: QPs summing {qps} where a lower rate's summed {last}"
			);
			first.get_or_insert(qps);
			last = qps;
		}
		assert!(
			Some(last) < first,
			"{kind}: the highest rate's QPs are no lower than the lowest's"
		);
	}
}

enum RateEncoder {
	One(Box<Encoder>),
	Many(Box<Encoders>),
}

impl RateEncoder {
	fn encode(&mut self, frame: Yuv420<'_>, key: bool, out: &mut Vec<u8>) -> Result<Encoded, Error> {
		match self {
			Self::One(encoder) => encoder.encode(frame, key, out),
			Self::Many(encoder) => encoder.encode(frame, key, out),
		}
	}

	fn reconstruction(&self) -> &Picture {
		match self {
			Self::One(encoder) => encoder.reconstruction(),
			Self::Many(encoder) => encoder.reconstruction(),
		}
	}
}

#[test]
fn rate_control_still() {
	rate_control("still");
}

#[test]
fn rate_control_pan() {
	rate_control("pan");
}

#[test]
fn rate_control_noise() {
	rate_control("noise");
}

#[test]
fn rate_control_cut() {
	rate_control("cut");
}

fn live_rate(constant: bool, bitrate: u32) -> Rate {
	let bitrate = NonZeroU32::new(bitrate).unwrap();
	if constant {
		Rate::Constant { bitrate }
	} else {
		Rate::Variable { bitrate }
	}
}

/// A dark frame with moving grain. Keep the chroma flat so even the low rates
/// can carry the texture at some QP.
fn grain(width: usize, height: usize, divisor: usize, levels: u64, rng: &mut Rng) -> Frame {
	let mut luma = vec![16; width * height];
	for y in 0..height / divisor {
		for x in 0..width / divisor {
			luma[y * width + x] += rng.below(levels) as u8;
		}
	}
	Frame {
		width,
		height,
		planes: [luma, vec![128; width * height / 4], vec![128; width * height / 4]],
	}
}

#[test]
fn cold_idr_and_rate_drop() {
	let (width, height) = (1280, 720);
	let mut rng = Rng::new(7);
	let dark = grain(width, height, 1, 16, &mut rng);
	let mut bars = grain(width, height, 1, 16, &mut rng);
	// The bars are sharp but aligned to the 4x4 blocks, whose SATD against their
	// own mean is zero. The untrained estimate misses the cost of these edges.
	for row in bars.planes[0].chunks_exact_mut(width).take(height / 8) {
		for (x, sample) in row.iter_mut().enumerate() {
			*sample = if (x / 4).count_ones() % 2 == 0 { 16 } else { 235 };
		}
	}
	for constant in [false, true] {
		for (first, next, bitrate) in [(&dark, &dark, 500_000), (&bars, &dark, 300_000)] {
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.rate = live_rate(constant, 4_000_000);
			let mut encoder = Encoder::new(config).unwrap();
			let mut au = Vec::new();
			assert!(encoder.encode(first.planes(), false, &mut au).unwrap().keyframe);
			assert!(au.len() <= 50_000, "cold IDR: {} bytes", au.len());
			au.clear();
			assert!(!encoder.encode(first.planes(), false, &mut au).unwrap().keyframe);
			encoder.set_rate(live_rate(constant, bitrate)).unwrap();
			au.clear();
			assert!(encoder.encode(next.planes(), true, &mut au).unwrap().keyframe);
			assert!(au.len() * 80 <= bitrate as usize, "{bitrate}: {} bytes", au.len());
		}
	}
}

/// Measure each second separately so an expensive startup can't hide a sustained
/// undershoot. The small moving patch on a flat background looks rendered.
#[test]
fn live_rate_tracking() {
	use crate::{Parser, Unit};

	for (width, height, divisor, bitrate, interval) in [
		(1280, 720, 4, 4_000_000, 5),
		(1280, 720, 4, 4_000_000, 10),
		(1280, 720, 8, 300_000, 60),
		(1280, 720, 8, 700_000, 60),
		(320, 180, 4, 150_000, 60),
		(320, 180, 4, 400_000, 60),
	] {
		for constant in [false, true] {
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.rate = live_rate(constant, bitrate);
			let mut encoder = Encoder::new(config).unwrap();
			let mut parser = Parser::new(usize::MAX);
			let mut rng = Rng::new(7);
			let mut au = Vec::new();
			let mut bits = [0usize; 2];
			let mut qps = Vec::new();
			for n in 0..60 {
				let frame = grain(width, height, divisor, 96, &mut rng);
				au.clear();
				let key = n % interval == 0;
				assert_eq!(encoder.encode(frame.planes(), key, &mut au).unwrap().keyframe, key);
				bits[n / 30] += 8 * au.len();
				if key {
					// No IDR may spend over 200 ms, even before the model has trained.
					assert!(
						40 * au.len() <= bitrate as usize,
						"{bitrate} frame {n}: {} bytes",
						au.len()
					);
				}
				let mut rest = au.as_slice();
				while let Some(unit) = parser.next(&mut rest).unwrap() {
					if let Unit::Slice { header, .. } = unit {
						qps.push(header.slice_qp);
					}
				}
				assert_eq!(qps.len(), n + 1);
			}
			// Use the same 10% tracking tolerance as retunes_in_place. Once settled,
			// the QPs stay within one doubling of the quantization step.
			for actual in bits {
				let target = bitrate as usize;
				assert!(
					actual.abs_diff(target) <= target / 10,
					"{bitrate} GOP {interval}: {bits:?}"
				);
			}
			let settled = &qps[30..];
			assert!(
				settled.iter().max().unwrap() - settled.iter().min().unwrap() <= 6,
				"{bitrate} GOP {interval}: {settled:?}"
			);
		}
	}
}

/// A key frame cannot re-spend outstanding bits, even in variable mode. Keep
/// the same fraction of the new rate owed across a drop.
#[test]
fn idr_debt_survives_retuning() {
	for constant in [false, true] {
		let mut control = Control::new(
			NonZeroU32::new(4_000_000).unwrap(),
			constant,
			(30, 1),
			3600,
			[f64::INFINITY; 2],
		);
		// 50 ms beyond one frame's drain.
		control.commit(true, 1_000_000, 1_000_000, 30, 333_333);
		control.set(NonZeroU32::new(300_000).unwrap(), constant);
		assert_eq!(control.room(true, false).round(), 15_000.0);
		control.commit(true, 1_000_000, 1_000_000, 40, 15_000);
		assert_eq!(control.room(true, false).round(), 10_000.0);
	}
}

/// Replay the worst retry sequence, missing by one bit even as QP goes up.
#[test]
fn idr_retries_end_at_the_quantizer_limit() {
	for rendered in [false, true] {
		for start in 0..51 {
			let mut qp = start;
			for retries in 0..3 {
				let next = Control::retry(true, rendered, qp, 400_001, 400_000.0, retries);
				assert!(next > qp);
				qp = next;
				if qp == 51 {
					break;
				}
			}
			assert_eq!(qp, 51);
		}
	}
}

/// Each phase has one second to settle and one second to measure on the same noise sequence.
#[test]
fn retunes_in_place() {
	for profile in PROFILES {
		use crate::{Parser, Unit};
		let frames = clip("noise", 64, 64, 60);
		let high = NonZeroU32::new(600_000).unwrap();
		let low = NonZeroU32::new(300_000).unwrap();
		let variable = |bitrate| Rate::Variable { bitrate };
		let constant = |bitrate| Rate::Constant { bitrate };
		let mut config = Config::new(64, 64, (30, 1));
		config.rate = variable(high);
		config.profile = profile;
		let mut encoder = Encoders::new(config).unwrap();
		let mut decoder = Decoder::new();
		let mut parser = Parser::new(usize::MAX);
		let mut n = 0u32;
		for rate in [
			variable(high),
			variable(low),
			variable(high),
			constant(high),
			constant(low),
			constant(high),
			Rate::Quantizer(0),
			Rate::Quantizer(51),
			variable(high),
		] {
			encoder.set_rate(rate).unwrap();
			assert_eq!(encoder.config().rate, rate);
			let mut bits = 0usize;
			for (i, frame) in frames.iter().enumerate() {
				let mut au = Vec::new();
				encoder.encode(frame.planes(), false, &mut au).unwrap();
				if i >= 30 {
					bits += 8 * au.len();
				}
				let mut rest = au.as_slice();
				if n == 0 {
					assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Sps { .. })));
					assert!(matches!(parser.next(&mut rest).unwrap(), Some(Unit::Pps { .. })));
				}
				let Some(Unit::Slice { nal, header, .. }) = parser.next(&mut rest).unwrap() else {
					panic!("expected a slice");
				};
				assert!(rest.is_empty());
				assert_eq!(header.frame_num, n % 16);
				if n > 0 {
					assert_eq!(nal.type_, NaluType::Slice);
					assert_eq!(header.slice_type, SliceType::P);
				}
				if let Rate::Quantizer(qp) = rate {
					assert_eq!(header.slice_qp, i32::from(qp));
				}
				let mut rest = au.as_slice();
				while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
					decoder.unit(n.into()).finish_with(nal).unwrap();
				}
				let got = decoder.next_picture().unwrap();
				let want = encoder.reconstruction();
				assert!(samples(got.planes()) == samples(want.planes()));
				n += 1;
			}
			if let Rate::Variable { bitrate } | Rate::Constant { bitrate } = rate {
				// One QP step changes the model's predicted rate by about 6%.
				let target = bitrate.get() as usize;
				assert!(
					bits.abs_diff(target) <= target * 10 / 100,
					"{rate:?} produced {bits} bits/s"
				);
			}
		}
	}
}

#[test]
fn rejects_invalid_retunes_atomically() {
	let mut encoder = Encoders::new(Config::new(64, 64, (30, 1))).unwrap();
	let mut baseline = Encoders::new(*encoder.config()).unwrap();
	let constant = |bits| Rate::Constant {
		bitrate: NonZeroU32::new(bits).unwrap(),
	};
	for enc in [&mut encoder, &mut baseline] {
		enc.set_rate(constant(64_000)).unwrap();
	}
	for frame in clip("noise", 64, 64, 4) {
		assert_eq!(encoder.set_rate(Rate::Quantizer(52)), Err(Error::Range));
		assert_eq!(encoder.set_rate(constant(64_001)), Err(Error::Level));
		assert_eq!(encoder.config(), baseline.config());
		let encode = |enc: &mut Encoders| {
			let mut au = Vec::new();
			enc.encode(frame.planes(), false, &mut au).unwrap();
			au
		};
		assert_eq!(encode(&mut encoder), encode(&mut baseline));
	}
}

/// Half a second of debt stays half a second when switching buffer policy and target together.
#[test]
fn retunes_buffer() {
	let mut control = Control::new(NonZeroU32::new(100_000).unwrap(), false, (10, 1), 1, [100_000.0; 2]);
	control.commit(true, 100, 100, 26, 60_000);
	control.set(NonZeroU32::new(10_000).unwrap(), true);
	assert_eq!(control.room(false, false), 5_000.0);
	control.set(NonZeroU32::new(100_000).unwrap(), false);
	assert_eq!(control.room(false, false), 100_000.0);
}

/// Refinements of a still picture — both near-zero skips and large bursts when QP drops past
/// the previous picture's — update the inter model without disturbing the new-content model.
#[test]
fn still_refinements_do_not_disturb_new_content_model() {
	let bitrate = NonZeroU32::new(737_280).unwrap();
	let mut control = Control::new(bitrate, false, (30, 1), 3600, [f64::INFINITY; 2]);
	let mut quiet = Control::new(bitrate, false, (30, 1), 3600, [f64::INFINITY; 2]);

	// Same initial IDR on both controllers.
	control.commit(true, 800_000, 800_000, 25, 128_000);
	quiet.commit(true, 800_000, 800_000, 25, 128_000);

	// Drive `control` through still skips and a large refinement burst that pushes the inter
	// model's coefficient well above 1.0.
	for (qp, bits) in [(24, 280), (20, 2_500), (16, 45_000), (13, 8_100), (9, 104_000)] {
		control.commit(false, 60_000, 0, qp, bits);
	}
	// Right after the burst, `control` still predicts a low QP for a new slide (where a
	// single P model poisoned by the burst would starve it past QP 40), while its inter model
	// reflects the burst on still refinements.
	let after_burst_new_qp = control.plan(false, true, 1_200_000, 1_200_000, 1_200_000).0;
	assert!(
		after_burst_new_qp <= 20,
		"refinement burst poisoned new-content QP to {after_burst_new_qp}"
	);
	assert!(
		control.plan(false, true, 60_000, 0, 0).0 > quiet.plan(false, true, 60_000, 0, 0).0,
		"refinement burst must teach the inter model"
	);
	// Drain the bucket so both controllers see the same buffer space, peak, and last QP:
	// their new-content predictions must match exactly, while a scroll/motion picture whose
	// intra share does not dominate motion still reads the poisoned inter model.
	for _ in 0..30 {
		control.commit(false, 0, 0, 20, 0);
		quiet.commit(false, 0, 0, 20, 0);
	}
	assert!(
		control.plan(false, true, 1_000_000, 520_000, 960_000).0
			> quiet.plan(false, true, 1_000_000, 520_000, 960_000).0,
		"scroll/motion frame with high moved share must stay on the inter model"
	);
	assert_eq!(
		control.plan(false, false, 1_200_000, 1_200_000, 1_200_000),
		quiet.plan(false, false, 1_200_000, 1_200_000, 1_200_000),
		"still refinements disturbed the untrained new-content model"
	);
	assert!(
		control.plan(false, true, 1_200_000, 1_200_000, 1_200_000).0
			< quiet.plan(false, true, 1_200_000, 1_200_000, 1_200_000).0,
		"cold-start controller before any trained P picture must keep the conservative quarter-window share"
	);

	// Once trained by a new-content P picture, further still skips and bursts still leave the
	// new-content model unchanged (including on rendered transitions using the half-window share).
	control.commit(false, 1_200_000, 1_200_000, 26, 180_000);
	quiet.commit(false, 1_200_000, 1_200_000, 26, 180_000);
	for (qp, bits) in [(22, 280), (18, 280), (10, 120_000), (6, 150_000)] {
		control.commit(false, 50_000, 0, qp, bits);
	}
	for _ in 0..30 {
		control.commit(false, 0, 0, 20, 0);
		quiet.commit(false, 0, 0, 20, 0);
	}
	assert_eq!(
		control.plan(false, true, 1_200_000, 1_200_000, 1_200_000),
		quiet.plan(false, true, 1_200_000, 1_200_000, 1_200_000),
		"still refinements disturbed the trained new-content model"
	);
}

/// A synthetic rendered slide: flat background with a banner, shaded panel, diagram outlines,
/// and sparse glyph lines.
fn slide((width, height): (usize, usize), [bg, accent, fg]: [u8; 3], [cb, cr]: [u8; 2], seed: u64) -> Frame {
	let mut luma = vec![bg; width * height];
	let mut rng = Rng::new(seed);
	for y in 0..height {
		for x in 0..width {
			if y < 32 || ((56..120).contains(&y) && (24..144).contains(&x)) {
				luma[y * width + x] = accent;
			}
		}
	}
	for line in 0..4 {
		let y0 = 136 + line * 22;
		for col in 0..(width - 48) / 8 {
			if rng.below(5) == 0 {
				continue;
			}
			let x0 = 24 + col * 8;
			let pattern = rng.next();
			for dy in 0..6 {
				for dx in 0..5 {
					if (pattern >> ((dy * 5 + dx) % 60)) & 1 == 1 {
						let (py, px) = (y0 + dy, x0 + dx);
						if py < height && px < width {
							luma[py * width + px] = fg;
						}
					}
				}
			}
		}
	}
	for i in 0..3 {
		let (bx, by) = (170 + (i * 35) % 100, 52 + i * 22);
		for y in by..by + 14 {
			for x in bx..bx + 44 {
				if y == by || y == by + 13 || x == bx || x == bx + 43 {
					luma[y * width + x] = fg;
				}
			}
		}
	}
	Frame {
		width,
		height,
		planes: [luma, vec![cb; width * height / 4], vec![cr; width * height / 4]],
	}
}

/// A synthetic rendered slide change after a still stretch must not starve the transition frame
/// regardless of which refinement phase precedes it, must obey rate and buffer limits on every
/// picture, and must stay bit-identical across 1, 2, 4, and 8 threads.
#[test]
fn slide_change_after_still_refinements() {
	use crate::{Parser, Unit};

	let (width, height) = (320, 240);
	let slide_a = slide((width, height), [235, 195, 30], [128, 128], 11);
	let slide_b = slide((width, height), [36, 72, 230], [116, 144], 97);
	assert!(Source::new(slide_a.planes(), (width, height)).unwrap().rendered);
	assert!(Source::new(slide_b.planes(), (width, height)).unwrap().rendered);

	let bitrate = NonZeroU32::new(160_000).unwrap();
	let buffer = f64::from(bitrate.get());
	let drain = buffer / 30.0;

	for profile in PROFILES {
		// Sweep transition frames across a full refinement cycle on one thread so any
		// refinement burst immediately before the slide change would poison a shared P model.
		for transition in 6..=15usize {
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.profile = profile;
			config.max_num_ref_frames = 1;
			config.threads = NonZeroUsize::MIN;
			config.rate = Rate::Variable { bitrate };
			let mut encoder = Encoder::new(config).unwrap();
			let mut parser = Parser::new(usize::MAX);
			for n in 0..=transition {
				let frame = if n < transition { &slide_a } else { &slide_b };
				let mut au = Vec::new();
				encoder.encode(frame.planes(), false, &mut au).unwrap();
				let mut rest = au.as_slice();
				let mut qp = None;
				while let Some(unit) = parser.next(&mut rest).unwrap() {
					if let Unit::Slice { header, .. } = unit {
						qp = Some(header.slice_qp);
					}
				}
				let qp = qp.unwrap();
				if n == transition {
					let quality = psnr(&samples(frame.planes()), &samples(encoder.reconstruction().planes()));
					assert!(
						qp <= 30,
						"{profile:?} transition at frame {transition}: starved at QP {qp} ({quality:.2} dB)"
					);
					assert!(
						quality >= 40.0,
						"{profile:?} transition at frame {transition}: PSNR {quality:.2} dB at QP {qp}"
					);
				}
			}
		}

		// Verify both rate modes, buffer/window limits, decoding, and bit-identity across
		// 1, 2, 4, and 8 threads across the full two-slide sequence.
		for constant in [false, true] {
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.profile = profile;
			config.max_num_ref_frames = 1;
			config.rate = if constant {
				Rate::Constant { bitrate }
			} else {
				Rate::Variable { bitrate }
			};
			let mut encoders: [Encoder; 4] = [1, 2, 4, 8].map(|threads| {
				Encoder::new(Config {
					threads: NonZeroUsize::new(threads).unwrap(),
					..config
				})
				.unwrap()
			});
			let mut parser = Parser::new(usize::MAX);
			let mut decoder = Decoder::new();
			let mut fill = 0.0;
			let transition = 13usize;

			for n in 0..24usize {
				let frame = if n < transition { &slide_a } else { &slide_b };
				let mut au = Vec::new();
				encoders[0].encode(frame.planes(), false, &mut au).unwrap();
				let want_recon = samples(encoders[0].reconstruction().planes());
				for (idx, encoder) in encoders[1..].iter_mut().enumerate() {
					let mut got = Vec::new();
					encoder.encode(frame.planes(), false, &mut got).unwrap();
					assert_eq!(got, au, "{profile:?} constant={constant} frame {n} slot {idx}");
					assert_eq!(
						samples(encoder.reconstruction().planes()),
						want_recon,
						"{profile:?} constant={constant} recon frame {n} slot {idx}"
					);
				}

				let bits = 8 * au.len();
				let mut rest = au.as_slice();
				let mut qp = None;
				while let Some(unit) = parser.next(&mut rest).unwrap() {
					if let Unit::Slice { header, .. } = unit {
						qp = Some(header.slice_qp);
					}
				}
				let qp = qp.unwrap();
				if n == 0 {
					assert!(
						bits as f64 <= buffer * 0.2 || qp == 51,
						"{profile:?} constant={constant}: IDR used {bits} bits at QP {qp}"
					);
				} else if constant {
					assert!(
						fill + bits as f64 <= buffer || qp == 51,
						"{profile:?} constant={constant}: frame {n} overflowed buffer at QP {qp}"
					);
				} else {
					assert!(
						bits as f64 <= buffer || qp == 51,
						"{profile:?} constant={constant}: frame {n} exceeded 1s window at QP {qp}"
					);
				}
				let next = (fill + bits as f64 - drain).max(0.0);
				fill = if qp == 51 { next.min(fill.max(buffer)) } else { next };

				let mut rest = au.as_slice();
				while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
					decoder.unit(n as u64).finish_with(nal).unwrap();
				}
				let decoded = decoder.next_picture().unwrap();
				assert_eq!(samples(decoded.planes()), want_recon);

				if n == transition {
					let quality = psnr(&samples(frame.planes()), &want_recon);
					assert!(
						qp <= 30,
						"{profile:?} constant={constant}: starved slide transition at QP {qp} ({quality:.2} dB)"
					);
					assert!(
						quality >= 40.0,
						"{profile:?} constant={constant}: low slide transition PSNR {quality:.2} dB (QP {qp})"
					);
				}
			}
		}
	}
}

/// A frame of `width` by `height` of dark lines of glyph-like strokes on white, repeating every
/// `period` rows, whose samples come from (`x`, `y`) moved by `mv` in the block [`moved`] says.
fn text(width: usize, height: usize, moved: impl Fn(usize, usize) -> [usize; 2]) -> Frame {
	let glyph = |x: usize, y: usize| {
		// Strokes two samples wide and three high in lines 14 high of 20, blank between words.
		let hash = Rng::new((x / 2 * 65_536 + y / 3) as u64 + 1).next() >> 32;
		if y % 20 < 14 && x % 40 < 32 && hash.is_multiple_of(3) {
			30
		} else {
			235
		}
	};
	let luma = (0..width * height).map(|i| {
		let (x, y) = (i % width, i / width);
		let [dx, dy] = moved(x, y);
		glyph(x + dx, y + dy)
	});
	Frame {
		width,
		height,
		planes: [
			luma.collect(),
			vec![128; width * height / 4],
			vec![128; width * height / 4],
		],
	}
}

/// The vector of each quadrant of a macroblock, or `None` where it is intra.
type Vectors = Option<[[i16; 2]; 4]>;

/// Encodes `frames` at `qp` on every count of threads, checks that each decodes to the reconstruction, and
/// returns each access unit's size and each macroblock's vectors in the last picture, by quadrant.
fn motion(profile: Profile, frames: &[Frame], qp: u8) -> (Vec<usize>, Vec<Vectors>) {
	let mut config = Config::new(frames[0].width as u32, frames[0].height as u32, (30, 1));
	config.rate = Rate::Quantizer(qp);
	config.profile = profile;
	let mut encoder = Encoders::new(config).unwrap();
	let mut decoder = Decoder::new();
	let mut sizes = Vec::new();
	for (n, frame) in frames.iter().enumerate() {
		let mut au = Vec::new();
		encoder.encode(frame.planes(), false, &mut au).unwrap();
		sizes.push(au.len());
		let mut rest = au.as_slice();
		while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
			decoder.unit(n as u64).finish_with(nal).unwrap();
		}
		let got_picture = decoder.next_picture().unwrap();
		let want = encoder.reconstruction();
		let got = samples(got_picture.planes());
		let want = samples(want.planes());
		assert!(got == want, "frame {n} differs from the reconstruction");
	}
	let motion = &encoder.reconstruction().motion;
	let vectors = motion.mv.iter().zip(&motion.intra);
	let vectors = vectors.map(|(mv, &intra)| (!intra).then(|| [0, 2, 8, 10].map(|at| mv[0][at])));
	(sizes, vectors.collect())
}

/// Text scrolled further than the local search reaches, up, down, and sideways, costs little more than
/// its vectors.
#[test]
fn finds_scrolls() {
	for profile in PROFILES {
		let (width, height) = (320, 256);
		for (from, to, mv) in [
			([128, 128], [128, 150], [0, 88]),
			([128, 128], [128, 101], [0, -108]),
			([128, 128], [165, 128], [148, 0]),
			([128, 128], [90, 128], [-152, 0]),
			([128, 128], [128, 247], [0, 476]),
		] {
			let frames = [from, to].map(|at| text(width, height, |_, _| at));
			let (sizes, vectors) = motion(profile, &frames, 28);
			// The macroblocks scrolled in from outside the picture have nothing to match.
			let found = vectors.iter().filter(|v| **v == Some([mv; 4])).count();
			let edge = [width.div_ceil(16), height.div_ceil(16)];
			let shown = (edge[0] - (mv[0].unsigned_abs() as usize).div_ceil(64))
				* (edge[1] - (mv[1].unsigned_abs() as usize).div_ceil(64));
			assert!(10 * found >= 9 * shown, "{mv:?}: {found} of {shown} macroblocks");
			assert!(
				sizes[1] * edge[0] * edge[1] < sizes[0] * (edge[0] * edge[1] - shown + shown / 8),
				"{mv:?}: {sizes:?}"
			);
		}
	}
}

/// Still windows over moving text, whose edges cross macroblocks at their middle, take each of the
/// partitions.
#[test]
fn splits_partitions() {
	for profile in PROFILES {
		let (width, height) = (192, 192);
		// Each window's size, repeating every 32 samples, and the quadrants it covers.
		for ([w, h], covered) in [([32, 8], &[0, 1][..]), ([8, 32], &[0, 2]), ([8, 8], &[0])] {
			let still = text(width, height, |_, _| [64, 64]);
			let moved = text(width, height, |x, y| {
				if x % 32 < w && y % 32 < h { [64, 64] } else { [64, 63] }
			});
			let (_, vectors) = motion(profile, &[still, moved], 24);
			let want = std::array::from_fn(|q| if covered.contains(&q) { [0, 0] } else { [0, -4] });
			// A window's corner is in one macroblock of four, its edge in one of two. Some are blank there.
			let found = vectors.iter().filter(|v| **v == Some(want)).count();
			let crossed = 12 * 12 / if covered.len() == 1 { 4 } else { 2 };
			assert!(3 * found > crossed, "{w}x{h} windows: {found} of {crossed} macroblocks");
		}
	}
}

/// Rendered text is told from a camera's noise, whatever the noise's level.
#[test]
fn tells_rendered_frames() {
	let (width, height) = (320usize, 240usize);
	let rendered = |frame: &Frame| Source::new(frame.planes(), (width, height)).unwrap().rendered;
	assert!(rendered(&text(width, height, |_, _| [0, 0])));
	let mut rng = Rng::new(1);
	for noise in [4, 16, 256] {
		let mut frame = text(width, height, |_, _| [0, 0]);
		for sample in &mut frame.planes[0] {
			*sample = (*sample).saturating_add(rng.below(noise) as u8 / 2);
			*sample = sample.saturating_sub(rng.below(noise) as u8);
		}
		assert!(!rendered(&frame), "{noise} levels of noise");
	}
}

/// Above [`MIN_RENDERED_QP`], a still rendered frame soon matches its prediction, so every macroblock skips.
#[test]
fn still_frames_settle() {
	for profile in PROFILES {
		for qp in [MIN_RENDERED_QP + 1, 16, 20, 28] {
			let still: [Frame; 12] = std::array::from_fn(|_| text(192, 192, |x, _| [x / 3, 0]));
			let (sizes, _) = motion(profile, &still, qp);
			assert!(sizes[11] <= 16, "QP {qp}: {sizes:?}");
		}
	}
}

/// At Level 3.1 the 108000 MB/s limit and MinCR of 4 allow a 720p IDR
/// 3600 macroblocks' compressed budget, then 4500 at 24 pictures/s (A.3.1).
/// At 4 pictures/s a frame's bits exceed even the IDR's MinCR limit.
#[test]
fn min_cr_caps() {
	let rate = NonZeroU32::new(14_000_000).unwrap();
	for constant in [false, true] {
		for (idr, fps, mbs) in [(true, 4, 3600), (false, 24, 4500)] {
			let caps = au_bits(Level::L3_1, (fps, 1), 3600);
			let control = Control::new(rate, constant, (fps, 1), 3600, caps);
			let cap = 384 * 8 * mbs / 4;
			let room = control.room(idr, false);
			assert_eq!(room, cap as f64);
			assert!(Control::retry(idr, false, 26, cap + 1, room, 0) > 26);
		}
	}
}

/// A key picture and a predicted one of a single macroblock, small enough for Miri.
fn one_macroblock(profile: Profile) {
	let mut config = Config::new(16, 16, (30, 1));
	config.rate = Rate::Quantizer(24);
	config.profile = profile;
	config.threads = NonZeroUsize::MIN;
	let mut encoder = Encoder::new(config).unwrap();
	let mut decoder = Decoder::new();
	let mut rng = Rng::new(7);
	for n in 0..2 {
		let mut stream = Vec::new();
		encoder
			.encode(Frame::new(16, 16, 9 * n, &mut rng).planes(), n == 0, &mut stream)
			.unwrap();
		let mut rest = &stream[..];
		while let Some(nal) = crate::split_annex_b(&mut rest, stream.len()).unwrap() {
			decoder.unit(0).finish_with(nal).unwrap();
		}
		let picture = decoder.next_picture().unwrap();
		assert_eq!(samples(picture.planes()), samples(encoder.reconstruction().planes()));
	}
}

#[test]
fn one_cavlc_macroblock_round_trips() {
	one_macroblock(Profile::ConstrainedBaseline);
}

#[test]
fn one_cabac_macroblock_round_trips() {
	one_macroblock(Profile::Main);
}

#[test]
fn one_high_macroblock_round_trips() {
	one_macroblock(Profile::High);
}

/// Adaptive quantization is opt-in, High-only, and cannot change a fixed QP.
#[test]
fn adaptive_quantization_config() {
	let mut config = Config::new(64, 64, (30, 1));
	assert!(!config.adaptive_quantization);
	config.adaptive_quantization = true;
	for profile in [Profile::ConstrainedBaseline, Profile::Main] {
		config.profile = profile;
		assert_eq!(config.level(), Err(Error::Unsupported));
		assert_eq!(Encoder::new(config).err(), Some(Error::Unsupported));
	}
	config.profile = Profile::High;
	let frame = Frame::new(64, 64, 0, &mut Rng::new(21));
	let encode = |adaptive_quantization| {
		let mut encoder = Encoder::new(Config {
			adaptive_quantization,
			..config
		})
		.unwrap();
		let mut stream = Vec::new();
		encoder.encode(frame.planes(), false, &mut stream).unwrap();
		stream
	};
	assert_eq!(encode(false), encode(true));
}

/// At a bitrate with adaptive quantization, High codes flat macroblocks at lower QPs than busy ones, and the stream still decodes to the
/// reconstruction, the same on any count of threads, whether macroblocks code a residual, skip or are `I_PCM`.
#[test]
fn adapts_to_flat_areas() {
	let (width, height) = (192, 128);
	let mut rng = Rng::new(21);
	// A quiet gradient on the left and texture on the right, all of it slowly brightening, with noise from
	// frame 9 that some rates code as `I_PCM`.
	let clip: Vec<_> = (0..12u32)
		.map(|n| {
			let mut frame = Frame::new(width, height, 0, &mut rng);
			for (at, sample) in frame.planes[0].iter_mut().enumerate() {
				let (x, y) = ((at % width) as u32, (at / width) as u32);
				*sample = if n >= 9 {
					rng.next() as u8
				} else if x < 96 {
					(90 + n / 3 + (x + y) / 16 + rng.below(3) as u32) as u8
				} else {
					(rng.below(120) as u32 + 60 + n) as u8
				};
			}
			frame
		})
		.collect();
	for constant in [false, true] {
		for bitrate in [60_000, 500_000, 4_000_000, 60_000_000] {
			let bitrate = NonZeroU32::new(bitrate).unwrap();
			let mut config = Config::new(width as u32, height as u32, (30, 1));
			config.profile = Profile::High;
			config.adaptive_quantization = true;
			config.rate = if constant {
				Rate::Constant { bitrate }
			} else {
				Rate::Variable { bitrate }
			};
			let mut encoder = Encoders::new(config).unwrap();
			let mut decoder = Decoder::new();
			let mut spread = false;
			for (n, frame) in clip.iter().enumerate() {
				let mut au = Vec::new();
				encoder.encode(frame.planes(), n == 5, &mut au).unwrap();
				let mut rest = au.as_slice();
				while let Some(nal) = crate::split_annex_b(&mut rest, au.len()).unwrap() {
					decoder.unit(n as u64).finish_with(nal).unwrap();
				}
				let got = decoder.next_picture().unwrap();
				assert!(
					samples(got.planes()) == samples(encoder.reconstruction().planes()),
					"frame {n} at {bitrate} differs from the reconstruction"
				);
				let qps = &encoder.one.mbs.qp;
				if n == 0 {
					let (flat, busy): (Vec<_>, Vec<_>) = (0..qps.len()).partition(|at| at % 12 < 6);
					let mean = |at: Vec<usize>| at.iter().map(|&at| f64::from(qps[at])).sum::<f64>() / at.len() as f64;
					spread = mean(flat) < mean(busy);
				}
			}
			// The lowest rate needs QP 51 throughout, and the highest QP 0.
			let ends = [60_000, 60_000_000].contains(&bitrate.get());
			assert!(spread || ends, "{bitrate}: flat macroblocks take no lower QP");
		}
	}
}

/// 1, 2, 4, and 8 threads produce bit-identical Annex B output and reconstructions across every
/// profile, including tight-bitrate `Stop::Over` rate-control retries and `I_PCM` / `Stop::Overflow`
/// exact-pass retries.
#[test]
fn multithread_bit_identity_with_retries_and_overflow() {
	let (width, height) = (192, 128);
	// Tight bitrate cut from still to full noise forces repeated `Stop::Over` retries on IDRs and P frames.
	let cut = clip("cut", width, height, 12);
	for profile in PROFILES {
		let mut config = Config::new(width as u32, height as u32, (1, 1));
		config.profile = profile;
		config.rate = Rate::Constant {
			bitrate: NonZeroU32::new(100_000).unwrap(),
		};
		let mut encoders: [Encoder; 4] = [1, 2, 4, 8].map(|threads| {
			Encoder::new(Config {
				threads: NonZeroUsize::new(threads).unwrap(),
				..config
			})
			.unwrap()
		});
		for (n, frame) in cut.iter().enumerate() {
			let key = n == 6;
			let mut expected = Vec::new();
			encoders[0].encode(frame.planes(), key, &mut expected).unwrap();
			let want_recon = samples(encoders[0].reconstruction().planes());
			for (idx, encoder) in encoders[1..].iter_mut().enumerate() {
				let mut got = Vec::new();
				encoder.encode(frame.planes(), key, &mut got).unwrap();
				assert_eq!(got, expected, "{profile:?} retry frame {n} on slot {idx}");
				assert_eq!(
					samples(encoder.reconstruction().planes()),
					want_recon,
					"{profile:?} retry recon frame {n} on slot {idx}"
				);
			}
		}
	}

	// QP 0 with alternating flat/noise frames exercises `I_PCM` and `Stop::Overflow` exact fallback.
	let mut rng = Rng::new(42);
	let noise_frames: Vec<_> = (0..4)
		.map(|n| {
			let mut frame = Frame::new(width, height, n, &mut rng);
			for plane in &mut frame.planes {
				for (i, sample) in plane.iter_mut().enumerate() {
					*sample = if (i / 16 + n) % 3 == 0 { 128 } else { rng.next() as u8 };
				}
			}
			frame
		})
		.collect();
	for profile in PROFILES {
		let mut config = Config::new(width as u32, height as u32, (30, 1));
		config.profile = profile;
		config.rate = Rate::Quantizer(0);
		let mut encoders: [Encoder; 4] = [1, 2, 4, 8].map(|threads| {
			Encoder::new(Config {
				threads: NonZeroUsize::new(threads).unwrap(),
				..config
			})
			.unwrap()
		});
		for (n, frame) in noise_frames.iter().enumerate() {
			let mut expected = Vec::new();
			encoders[0].encode(frame.planes(), n == 0, &mut expected).unwrap();
			for (idx, encoder) in encoders[1..].iter_mut().enumerate() {
				let mut got = Vec::new();
				encoder.encode(frame.planes(), n == 0, &mut got).unwrap();
				assert_eq!(got, expected, "{profile:?} qp0 frame {n} on slot {idx}");
			}
		}
	}
}

/// `threads = 1` and single-row frames never start a pool; multi-threaded encoders start their
/// pool lazily on the first valid encode and join every worker thread when dropped at any point.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn encoder_pool_lifecycle_and_drop_joins_threads() {
	let frame = Frame::new(128, 64, 0, &mut Rng::new(11));
	let bad = Frame::new(64, 64, 0, &mut Rng::new(12));

	// Single-threaded encoder stays completely free of a worker pool.
	let mut single = Encoder::new(Config::new(128, 64, (30, 1))).unwrap();
	assert!(single.pool_live_workers().is_none());
	single.encode(frame.planes(), false, &mut Vec::new()).unwrap();
	assert!(single.pool_live_workers().is_none());

	// 16x16 caps effective parallelism to 1, so no pool starts even when `threads = 8`.
	let small_frame = Frame::new(16, 16, 0, &mut Rng::new(13));
	let mut small_cfg = Config::new(16, 16, (30, 1));
	small_cfg.threads = NonZeroUsize::new(8).unwrap();
	let mut small = Encoder::new(small_cfg).unwrap();
	small.encode(small_frame.planes(), false, &mut Vec::new()).unwrap();
	assert!(small.pool_live_workers().is_none());

	// Multi-threaded encoder: lazy init, stays unstarted across validation errors, joins on drop.
	let mut cfg = Config::new(128, 64, (30, 1));
	cfg.profile = Profile::Main;
	cfg.threads = NonZeroUsize::new(4).unwrap();
	let mut enc = Encoder::new(cfg).unwrap();
	assert!(enc.pool_live_workers().is_none(), "pool must start lazily");
	assert_eq!(enc.encode(bad.planes(), false, &mut Vec::new()), Err(Error::Range));
	assert!(enc.pool_live_workers().is_none(), "invalid frame must not start pool");

	// Drop before any valid encode.
	drop(enc);

	// Drop after encoding frames and after an error following valid encodes.
	let mut enc = Encoder::new(cfg).unwrap();
	enc.encode(frame.planes(), false, &mut Vec::new()).unwrap();
	let live = enc.pool_live_workers().expect("pool started on first encode");
	assert_eq!(live.load(Ordering::Acquire), 3);
	enc.encode(frame.planes(), false, &mut Vec::new()).unwrap();
	assert_eq!(enc.encode(bad.planes(), false, &mut Vec::new()), Err(Error::Range));
	assert_eq!(live.load(Ordering::Acquire), 3);
	drop(enc);
	assert_eq!(live.load(Ordering::Acquire), 0, "dropping Encoder joins every thread");
}

/// Creating and dropping many multi-threaded encoders never leaks threads or hangs.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn create_and_drop_many_encoders() {
	let frame = Frame::new(256, 128, 0, &mut Rng::new(77));
	let mut out = Vec::new();
	for i in 0..32 {
		let threads = if i % 2 == 0 { 4 } else { 8 };
		let mut cfg = Config::new(256, 128, (30, 1));
		cfg.profile = PROFILES[i % 3];
		cfg.threads = NonZeroUsize::new(threads).unwrap();
		let mut enc = Encoder::new(cfg).unwrap();
		out.clear();
		enc.encode(frame.planes(), false, &mut out).unwrap();
		let live = enc.pool_live_workers().expect("pool started");
		assert_eq!(live.load(Ordering::Acquire), threads - 1);
		drop(enc);
		assert_eq!(live.load(Ordering::Acquire), 0, "iteration {i}");
	}
}

/// Failing to start the first, a middle, or the last worker thread keeps the workers that did
/// start (down to the caller alone), encodes IDRs, P frames, and rate-control retries bit-identical
/// to `threads = 1`, and joins every started thread on `Drop`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn encode_pool_spawn_failure_encodes_with_started_workers() {
	let (width, height) = (192, 128);
	// Cut from still to noise at a tight bitrate forces `Stop::Over` rate-control retries.
	let frames = clip("cut", width, height, 10);

	for profile in PROFILES {
		let mut base_cfg = Config::new(width as u32, height as u32, (1, 1));
		base_cfg.profile = profile;
		base_cfg.rate = Rate::Constant {
			bitrate: NonZeroU32::new(100_000).unwrap(),
		};

		let mut single = Encoder::new(base_cfg).unwrap();
		let expected: Vec<(Vec<u8>, Vec<u8>)> = frames
			.iter()
			.enumerate()
			.map(|(n, frame)| {
				let mut au = Vec::new();
				single.encode(frame.planes(), n == 5, &mut au).unwrap();
				(au, samples(single.reconstruction().planes()))
			})
			.collect();

		let mut mt_cfg = base_cfg;
		mt_cfg.threads = NonZeroUsize::new(4).unwrap();

		// 3 background workers: fail first (0), middle (1), and last (2).
		for fail_at in [0usize, 1, 2] {
			let mut enc = Encoder::new(mt_cfg).unwrap();
			let attempts = Arc::new(AtomicUsize::new(0));
			let live = Arc::new(AtomicUsize::new(0));
			let attempts_ref = Arc::clone(&attempts);
			let live_ref = Arc::clone(&live);
			enc.try_init_pool_with_spawner(move |body| {
				let idx = attempts_ref.fetch_add(1, Ordering::AcqRel);
				if idx == fail_at {
					return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "EAGAIN"));
				}
				let live_thread = Arc::clone(&live_ref);
				live_thread.fetch_add(1, Ordering::AcqRel);
				std::thread::Builder::new().spawn(move || {
					struct Guard(Arc<AtomicUsize>);
					impl Drop for Guard {
						fn drop(&mut self) {
							self.0.fetch_sub(1, Ordering::AcqRel);
						}
					}
					let _g = Guard(live_thread);
					body();
				})
			})
			.expect("thread start failure must keep started workers instead of failing");

			assert_eq!(attempts.load(Ordering::Acquire), fail_at + 1);
			let pool_live = enc.pool_live_workers().expect("pool initialized");
			assert_eq!(pool_live.load(Ordering::Acquire), fail_at);
			assert_eq!(live.load(Ordering::Acquire), fail_at);

			for (n, (frame, (want_au, want_recon))) in frames.iter().zip(&expected).enumerate() {
				let mut got = Vec::new();
				enc.encode(frame.planes(), n == 5, &mut got).unwrap();
				assert_eq!(&got, want_au, "{profile:?} fail_at={fail_at} frame={n}");
				assert_eq!(
					&samples(enc.reconstruction().planes()),
					want_recon,
					"{profile:?} fail_at={fail_at} recon frame={n}"
				);
			}

			drop(enc);
			assert_eq!(pool_live.load(Ordering::Acquire), 0);
			assert_eq!(live.load(Ordering::Acquire), 0);
		}
	}
}
