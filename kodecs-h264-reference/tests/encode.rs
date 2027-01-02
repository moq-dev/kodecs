//! Every encoder on every raw source, its stream checked bit for bit in all three decoders:
//! x264's and kodecs-h264's against their own reconstruction, and
//! OpenH264's, which exposes none, against FFmpeg's pictures. The reference encoders prove the
//! check on encoders known to be right.

use std::sync::OnceLock;

use kodecs_h264::encode::{Config, FrameControl, LongTermSlot, Profile, Rate as KodecsRate};
use kodecs_h264::{Marking, Mmco, NaluType, Parser, SliceHeader, SliceType, Unit};
use kodecs_h264_harness::encode::{self, Encoded, Rate, Settings};
use kodecs_h264_harness::kodecs::{self, Kodecs};
use kodecs_h264_harness::source::{self, Source};
use kodecs_h264_harness::{Decoder, Encoder, Result, in_scope, metrics};
use kodecs_h264_reference::lineup::QPS;
use kodecs_h264_reference::x264::{self, Preset};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, openh264, openh264::OpenH264};

/// Every source, read once for every test.
fn sources() -> &'static [Source] {
	static SOURCES: OnceLock<Vec<Source>> = OnceLock::new();
	SOURCES.get_or_init(|| {
		let names = source::sources();
		assert!(!names.is_empty(), "inputs/h264-sources.txt lists no sources");
		names
			.iter()
			.map(|name| Source::open(name).unwrap_or_else(|err| panic!("{name}: {err}")))
			.collect()
	})
}

fn settings(source: &Source, threads: usize) -> Settings {
	let frame = &source.frames[0];
	Settings {
		width: frame.width,
		height: frame.height,
		fps: source.fps,
		// A mid-range live bitrate: 2.5 Mbit/s at 720p, 5.6 at 1080p.
		rate: Rate::Bitrate((frame.width * frame.height * 27 / 10) as u32),
		intra: false,
		threads,
	}
}

/// `source`'s settings with every picture intra at `qp`, on one thread.
fn intra(source: &Source, qp: u8) -> Settings {
	Settings {
		rate: Rate::Qp(qp),
		intra: true,
		..settings(source, 1)
	}
}

/// `source`'s settings with P pictures at `qp`, on one thread.
fn live_qp(source: &Source, qp: u8) -> Settings {
	Settings {
		rate: Rate::Qp(qp),
		..settings(source, 1)
	}
}

/// Encodes `source` with `encoder`, then [`check`]s the stream and that every slice of it is an
/// I slice at `qp`.
fn check_intra_stream(source: &Source, encoder: &mut dyn Encoder, qp: u8) {
	let encoded = encode::encode(encoder, source.frames.iter().map(|f| (f, false))).unwrap();
	check_intra(&encoded.stream, qp);
	check_encoded(source, &encoded).unwrap();
}

/// Fails unless every slice of `stream` is an I slice at `qp`.
fn check_intra(stream: &[u8], qp: u8) {
	let mut parser = Parser::new(stream.len());
	let mut rest = stream;
	let mut slices = 0;
	while let Some(unit) = parser.next(&mut rest).unwrap() {
		if let Unit::Slice { header, .. } = unit {
			assert_eq!(header.slice_type, SliceType::I);
			assert_eq!(header.slice_qp, i32::from(qp));
			slices += 1;
		}
	}
	assert!(slices > 0);
}

/// Encodes `source` and checks the stream in all three decoders.
fn check(source: &Source, mut encoder: impl Encoder) -> Result<()> {
	check_encoded(
		source,
		&encode::encode(&mut encoder, source.frames.iter().map(|f| (f, false)))?,
	)
}

/// Compares each decoder's pictures with the encoder's reconstruction or FFmpeg's pictures.
fn check_encoded(source: &Source, encoded: &Encoded) -> Result<()> {
	assert!(in_scope(&encoded.stream), "{}: outside decoder scope", source.name);
	let want = match &encoded.reconstruction {
		Some(frames) => frames.clone(),
		None => encode::decode(encoded, &mut Ffmpeg::strict()?)?,
	};
	// A stream the decoders agree on could still be garbage, such as one whose planes the
	// encoder read wrong; a sound encode at these rates is well above this.
	let quality = metrics::quality(&source.frames, &want);
	assert!(quality.psnr > 30.0, "{}: PSNR {:.2} dB", source.name, quality.psnr);

	let decoders: [(&str, Box<dyn Decoder>); 3] = [
		("FFmpeg", Box::new(Ffmpeg::strict()?)),
		("OpenH264", Box::new(OpenH264::new()?)),
		("kodecs-h264", Box::new(Kodecs::new())),
	];
	for (name, mut decoder) in decoders {
		compare(encoded, &want, decoder.as_mut())
			.map_err(|err| kodecs_h264_harness::Error::Decoder(format!("{}: {name}: {err}", source.name).into()))?;
	}
	Ok(())
}

fn compare(encoded: &Encoded, want: &[source::Frame], decoder: &mut dyn Decoder) -> Result<()> {
	encode::compare(want, &encode::decode(encoded, decoder)?)
}

/// x264 at each preset, Constrained Baseline, which kodecs-h264's decoder checks too.
#[test]
fn x264_baseline() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264 at each preset, with the High profile tools the preset enables.
#[test]
fn x264_high() {
	for source in sources() {
		for preset in [Preset::Ultrafast, Preset::Veryfast, Preset::Medium] {
			let config = x264::Config {
				preset,
				sliced: false,
				baseline: false,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 1), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264's threads, sliced (a slice each) and by frame (output held back a frame each), which
/// `encode::encode` must still collect in order.
#[test]
fn x264_threads() {
	for source in sources() {
		for sliced in [false, true] {
			let config = x264::Config {
				preset: Preset::Veryfast,
				sliced,
				baseline: true,
				reconstruct: true,
			};
			let encoder = x264::Encoder::new(&settings(source, 4), config).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// OpenH264 on one thread and on four, which codes four slices.
#[test]
fn openh264() {
	for source in sources() {
		for threads in [1, 4] {
			let encoder = openh264::Encoder::new(&settings(source, threads)).unwrap();
			check(source, encoder).unwrap();
		}
	}
}

/// x264 at `medium`, Constrained Baseline, and OpenH264, each with every picture intra at a fixed
/// QP: the settings `just compression` compares kodecs-h264 at.
#[test]
fn reference_intra() {
	for source in sources() {
		let qp = QPS[1];
		let config = x264::Config {
			preset: Preset::Medium,
			sliced: false,
			baseline: true,
			reconstruct: true,
		};
		let encoders: [Box<dyn Encoder>; 2] = [
			Box::new(x264::Encoder::new(&intra(source, qp), config).unwrap()),
			Box::new(openh264::Encoder::new(&intra(source, qp)).unwrap()),
		];
		for mut encoder in encoders {
			check_intra_stream(source, encoder.as_mut(), qp);
		}
	}
}

/// kodecs-h264's Constrained Baseline encoder at the ends of the QP curves, with P pictures and every
/// picture intra, and at QP 0, its highest rate, on a few frames.
#[test]
fn kodecs() {
	check_profile(Profile::ConstrainedBaseline);
}

/// The same in Main, whose CABAC at QP 0 also pads the screens' pictures with `cabac_zero_word`s.
#[test]
fn kodecs_main() {
	check_profile(Profile::Main);
}

/// The same in High, with both transforms.
#[test]
fn kodecs_high() {
	check_profile(Profile::High);
}

fn check_profile(profile: Profile) {
	let open = |settings: &Settings| kodecs::Encoder::with_profile(settings, profile).unwrap();
	for source in sources() {
		for qp in [QPS[0], QPS[3]] {
			check_intra_stream(source, &mut open(&intra(source, qp)), qp);
			let mut encoder = open(&live_qp(source, qp));
			let encoded = check_keys(&source.frames, &mut encoder, qp);
			check_encoded(source, &encoded).unwrap();
		}
		let few = Source {
			frames: source.frames[..3].to_vec(),
			..source.clone()
		};
		check(&few, open(&intra(source, 0))).unwrap();
		check(&few, open(&live_qp(source, 0))).unwrap();
	}
}

/// How many frames [`check_references`] codes, past where `frame_num` wraps twice.
const CONTROLLED: usize = 48;

/// Codes [`CONTROLLED`] frames of `source`, going back and forth over a few of them so that older references match best.
fn check_references(
	name: &str,
	profile: Profile,
	references: u8,
	control: impl Fn(u64) -> Step + 'static,
) -> (Source, Encoded) {
	let whole = sources().iter().find(|source| source.name == name).expect("a source");
	let frames = (0..CONTROLLED)
		.map(|n| whole.frames[[0, 1, 2, 1, 3][n % 5]].clone())
		.collect();
	let source = Source {
		frames,
		..whole.clone()
	};
	let mut config = Config::new(
		source.frames[0].width as u32,
		source.frames[0].height as u32,
		source.fps,
	);
	config.rate = KodecsRate::Quantizer(QPS[1]);
	config.profile = profile;
	config.threads = 4.try_into().unwrap();
	config.max_num_ref_frames = references;
	let mut encoder = kodecs::Encoder::with_config(config)
		.unwrap()
		.controlled(move |n, encoder| match control(n) {
			Step::Normal => FrameControl::Normal,
			Step::Mark(slot) => FrameControl::MarkLongTerm(LongTermSlot::new(slot).unwrap()),
			Step::Recover(slot) => {
				let token = encoder.long_term(LongTermSlot::new(slot).unwrap());
				FrameControl::Recover(token.expect("a marked slot"))
			}
		});
	let encoded = encode::encode(&mut encoder, source.frames.iter().map(|frame| (frame, false))).unwrap();
	check_encoded(&source, &encoded).unwrap();
	(source, encoded)
}

/// How [`check_references`] codes a frame.
enum Step {
	Normal,
	Mark(u8),
	Recover(u8),
}

/// The header of each access unit's slice.
fn headers(encoded: &Encoded) -> Vec<SliceHeader> {
	let mut parser = Parser::new(encoded.stream.len());
	let mut headers = Vec::new();
	let mut rest = &encoded.stream[..];
	while let Some(unit) = parser.next(&mut rest).unwrap() {
		if let Unit::Slice { header, .. } = unit {
			headers.push(header);
		}
	}
	assert_eq!(headers.len(), encoded.units.len());
	headers
}

/// Several short-term references, which every decoder lists in the same order across `frame_num`'s wraps.
#[test]
fn kodecs_many_references() {
	for name in ["camera-720p", "screen-720p"] {
		for profile in [Profile::ConstrainedBaseline, Profile::Main, Profile::High] {
			let (_, encoded) = check_references(name, profile, 4, |_| Step::Normal);
			for (n, header) in headers(&encoded).iter().enumerate().skip(1) {
				assert_eq!(usize::from(header.num_ref_idx_l0_active), n.min(4));
			}
		}
	}
}

/// Run the variable-rate benchmark configuration through all decoders. The camera
/// exercises AQ and the midpoint IDR resets a full four-reference list.
#[test]
fn kodecs_variable_references() {
	let source = Source::open("camera-720p").unwrap();
	for profile in [Profile::Main, Profile::High] {
		let mut config = kodecs_h264_reference::lineup::variable(&source, profile, 4, 3_000_000, 4.try_into().unwrap());
		config.adaptive_quantization = profile == Profile::High;
		let mut encoder = kodecs::Encoder::with_config(config).unwrap();
		let key = source.frames.len() / 2;
		let encoded = encode::encode(
			&mut encoder,
			source.frames.iter().enumerate().map(|(n, f)| (f, n == key)),
		)
		.unwrap();
		check_encoded(&source, &encoded).unwrap();
		for (n, header) in headers(&encoded).iter().enumerate() {
			if n.is_multiple_of(key) {
				assert_eq!(header.slice_type, SliceType::I);
			} else {
				assert_eq!(usize::from(header.num_ref_idx_l0_active), (n % key).min(4));
			}
		}
	}
}

/// Long-term marks that hold short-term references in the buffer past where `frame_num` wraps, and recoveries from
/// them, in a decoder that gets every picture and in one that loses those before a recovery.
#[test]
fn kodecs_long_term_references() {
	// Frame 0's number returns at frame 16, and frame 15 forgets it. Frame 24 recovers, which makes its
	// own 0, so frame 39 forgets it.
	let control = |n, slot| match n {
		0 | 10 | 11 | 20..24 | 25 | 26 | 44.. => Step::Normal,
		24 => Step::Recover(slot),
		_ => Step::Mark(slot),
	};
	for name in ["camera-720p", "screen-720p"] {
		// OpenH264 2.7.0 finds only slot 0 in a CABAC slice: its `WelsReorderRefList2` looks for a
		// `uiLongTermPicNum`, which marking the current picture leaves 0, where 8.2.4.1 makes it the slot's index.
		for (profile, slot) in [(Profile::ConstrainedBaseline, 1), (Profile::High, 0)] {
			let (source, encoded) = check_references(name, profile, 4, move |n| control(n, slot));
			let headers = headers(&encoded);
			let forgets = |n: usize| matches!(&headers[n].marking, Some(Marking::Adaptive(ops)) if ops.contains(&Mmco::ForgetShort(14)));
			assert!(forgets(15) && forgets(39), "{:?} {:?}", headers[15], headers[39]);
			assert_eq!(headers[24].marking, Some(Marking::Adaptive(vec![Mmco::ForgetAll])));

			for lost in [20..24, 22..24] {
				check_lossy(&source, &encoded, lost);
			}
		}
	}
}

/// [`check_encoded`] for a decoder that never gets the access units in `lost`.
fn check_lossy(source: &Source, encoded: &Encoded, lost: std::ops::Range<usize>) {
	let (mut frames, mut left) = (Vec::new(), Encoded::default());
	let mut reconstruction = Vec::new();
	for n in (0..encoded.units.len()).filter(|n| !lost.contains(n)) {
		let start = left.stream.len();
		left.stream.extend_from_slice(encoded.unit(n));
		left.units.push(start..left.stream.len());
		frames.push(source.frames[n].clone());
		reconstruction.push(encoded.reconstruction.as_ref().unwrap()[n].clone());
	}
	left.reconstruction = Some(reconstruction);
	let source = Source {
		frames,
		..source.clone()
	};
	check_encoded(&source, &left).unwrap();
}

/// The reference adapters must honor the same requests on the fixed-QP path.
#[test]
fn reference_keys() {
	let source = &sources()[0];
	let qp = QPS[1];
	let settings = live_qp(source, qp);
	let config = x264::Config {
		preset: Preset::Medium,
		sliced: false,
		baseline: true,
		reconstruct: true,
	};
	let mut x264 = x264::Encoder::new(&settings, config).unwrap();
	let mut openh264 = openh264::Encoder::new(&settings).unwrap();
	for encoder in [&mut x264 as &mut dyn Encoder, &mut openh264] {
		check_keys(&source.frames[..5], encoder, qp);
	}
}

/// Keep the key requests independent of the encoder's all-intra setting.
fn check_keys(frames: &[source::Frame], encoder: &mut dyn Encoder, qp: u8) -> Encoded {
	let requested = |i| matches!(i, 2 | 3);
	let encoded = encode::encode(encoder, frames.iter().enumerate().map(|(i, f)| (f, requested(i)))).unwrap();
	let mut parser = Parser::new(encoded.stream.len());
	for index in 0..encoded.units.len() {
		let key = index == 0 || requested(index);
		let mut unit = encoded.unit(index);
		let mut slices = 0;
		while let Some(nal) = parser.next(&mut unit).unwrap() {
			if let Unit::Slice { nal, header, .. } = nal {
				assert_eq!(nal.type_ == NaluType::SliceIdr, key, "frame {index}");
				assert_eq!(header.slice_type, if key { SliceType::I } else { SliceType::P });
				assert_eq!(header.slice_qp, i32::from(qp));
				slices += 1;
			}
		}
		assert_eq!(slices, 1);
	}
	encoded
}

/// kodecs-h264's bitrate modes, in both profiles, on the camera and screen sources at the live bitrate
/// [`settings`] picks, on four threads, with a key frame requested halfway: each stream, its slices' QPs varying,
/// decodes in all three decoders to the reconstruction. Prints each mode's achieved bitrate
/// against its target, and its PSNR, with `--nocapture`, for a reader to judge, since no
/// threshold fits every source.
#[test]
fn kodecs_rate() {
	use std::num::{NonZeroU32, NonZeroUsize};

	for source in sources() {
		if !(source.name.starts_with("camera") || source.name.starts_with("screen")) {
			continue;
		}
		let Rate::Bitrate(target) = settings(source, 1).rate else {
			unreachable!("live settings hold a bitrate");
		};
		let bitrate = NonZeroU32::new(target).unwrap();
		let (width, height) = (source.frames[0].width, source.frames[0].height);
		let variable = KodecsRate::Variable { bitrate };
		let constant = KodecsRate::Constant { bitrate };
		for (mode, profile, rate) in [
			("variable", Profile::ConstrainedBaseline, variable),
			("constant", Profile::ConstrainedBaseline, constant),
			("Main variable", Profile::Main, variable),
			("Main constant", Profile::Main, constant),
			("High variable", Profile::High, variable),
			("High constant", Profile::High, constant),
		] {
			let mut config = Config::new(width as u32, height as u32, source.fps);
			config.rate = rate;
			config.profile = profile;
			config.threads = NonZeroUsize::new(4).unwrap();
			let mut encoder = kodecs::Encoder::with_config(config).unwrap();
			let key = source.frames.len() / 2;
			let encoded = encode::encode(
				&mut encoder,
				source.frames.iter().enumerate().map(|(n, f)| (f, n == key)),
			)
			.unwrap();
			check_encoded(source, &encoded).unwrap();
			let (fps_num, fps_den) = source.fps;
			let seconds = source.frames.len() as f64 * f64::from(fps_den) / f64::from(fps_num);
			let achieved = 8.0 * encoded.stream.len() as f64 / seconds;
			let quality = metrics::quality(&source.frames, encoded.reconstruction.as_ref().unwrap());
			eprintln!(
				"{} {mode}: {:.0} kbit/s of {:.0} ({:.2}x), PSNR {:.2} dB",
				source.name,
				achieved / 1000.0,
				f64::from(target) / 1000.0,
				achieved / f64::from(target),
				quality.psnr,
			);
		}
	}
}

/// `camera-1080p` keeps improving as `Rate::Variable` gets more bits, including across the
/// 5--9 Mbit/s range whose IDR debt previously starved its following P pictures.
#[test]
fn kodecs_variable_camera_quality_rises() {
	use std::num::{NonZeroU32, NonZeroUsize};

	let source = Source::open("camera-1080p").unwrap();
	for profile in [Profile::ConstrainedBaseline, Profile::Main, Profile::High] {
		let (mut previous_psnr, mut previous_ssim) = (None, None);
		for target in [5_000_000, 6_000_000, 7_000_000, 8_000_000, 9_000_000, 10_000_000] {
			let mut config = Config::new(
				source.frames[0].width as u32,
				source.frames[0].height as u32,
				source.fps,
			);
			config.rate = KodecsRate::Variable {
				bitrate: NonZeroU32::new(target).unwrap(),
			};
			config.profile = profile;
			config.threads = NonZeroUsize::MIN;
			let mut encoder = kodecs::Encoder::with_config(config).unwrap();
			let key = source.frames.len() / 2;
			let encoded = encode::encode(
				&mut encoder,
				source.frames.iter().enumerate().map(|(n, frame)| (frame, n == key)),
			)
			.unwrap();
			check_encoded(&source, &encoded).unwrap();
			let reconstruction = encoded.reconstruction.as_ref().unwrap();
			let quality = metrics::quality(&source.frames, reconstruction);
			for (frame, qp, bits, limit, fill) in idr_telemetry(&source, &encoded, target) {
				assert!(
					bits as f64 <= limit || qp == 51,
					"{profile:?} at {target}: IDR {frame} used {bits} of {limit} bits"
				);
				eprintln!("{profile:?} {target}: IDR {frame} QP {qp}, {bits} bits, limit {limit:.0}, fill {fill:.0}");
			}
			assert!(
				previous_psnr.is_none_or(|last: f64| quality.psnr >= last),
				"{profile:?} at {target}: PSNR {:.3} regressed from {:.3}",
				quality.psnr,
				previous_psnr.unwrap_or(f64::NAN)
			);
			assert!(
				previous_ssim.is_none_or(|last: f64| quality.ssim >= last),
				"{profile:?} at {target}: SSIM {:.6} regressed from {:.6}",
				quality.ssim,
				previous_ssim.unwrap_or(f64::NAN)
			);
			previous_psnr = Some(quality.psnr);
			previous_ssim = Some(quality.ssim);
		}
	}
}

/// Force 3 and 6 IDRs per second on camera motion, where the 100 ms limit applies.
#[test]
fn kodecs_camera_frequent_idrs() {
	let mut source = Source::open("camera-720p").unwrap();
	source.fps = (30, 1);
	assert_eq!(source.frames.len(), 60);
	let bitrate = 4_000_000.try_into().unwrap();
	for rate in [KodecsRate::Variable { bitrate }, KodecsRate::Constant { bitrate }] {
		for interval in [5, 10] {
			let mut config = Config::new(1280, 720, source.fps);
			config.rate = rate;
			let mut encoder = kodecs::Encoder::with_config(config).unwrap();
			let input = source.frames.iter().enumerate().map(|(i, f)| (f, i % interval == 0));
			let encoded = encode::encode(&mut encoder, input).unwrap();
			let keys = idr_telemetry(&source, &encoded, bitrate.get());
			assert_eq!(keys.len(), source.frames.len() / interval);
			for (n, (index, _, bits, limit, _)) in keys.into_iter().enumerate() {
				assert_eq!(index, n * interval);
				assert!(
					bits as f64 <= limit,
					"{rate:?} frame {index} used {bits} of {limit} bits"
				);
			}
			let actual = 8 * encoded.stream.len() / 2;
			let target = bitrate.get() as usize;
			assert!(
				actual.abs_diff(target) <= target / 10,
				"{rate:?} GOP {interval}: {actual}"
			);
		}
	}
}

/// Repeat a two-second GOP with a trained controller. Treating the first P picture
/// as a scene cut after the smaller IDR cost 0.63 dB here on the second GOP.
#[test]
fn kodecs_variable_camera_after_idr() {
	let source = Source::open("camera-720p").unwrap();
	let frames = &source.frames;
	assert_eq!(frames.len(), 60);
	let mut config = Config::new(1280, 720, (30, 1));
	config.rate = KodecsRate::Variable {
		bitrate: 2_000_000.try_into().unwrap(),
	};
	let mut encoder = kodecs::Encoder::with_config(config).unwrap();
	let gop = frames.len();
	let input = (0..2 * gop).map(|i| (&frames[i % gop], i % gop == 0));
	let encoded = encode::encode(&mut encoder, input).unwrap();
	let bits = 8 * (encoded.stream.len() - encoded.units[gop].start);
	assert!(bits.abs_diff(4_000_000) <= 400_000, "second GOP used {bits} bits");
	let quality = metrics::quality(frames, &encoded.reconstruction.unwrap()[gop..]);
	// The previous quarter-window controller achieved 36.897 dB.
	assert!(quality.psnr >= 36.89, "second GOP PSNR {:.3}", quality.psnr);
}

/// Camera IDRs' limits and actual bits, from the same bucket recurrence as
/// [`Control`](kodecs_h264::encode)'s one-second window. This makes the plateau diagnosis
/// reproducible without exposing rate-control state in the public encoder API.
fn idr_telemetry(source: &Source, encoded: &Encoded, target: u32) -> Vec<(usize, i32, usize, f64, f64)> {
	let fps = f64::from(source.fps.0) / f64::from(source.fps.1);
	let frame = f64::from(target) / fps;
	let buffer = f64::from(target);
	let mut fill = 0.0;
	let mut rows = Vec::new();
	let mut parser = Parser::new(encoded.stream.len());
	for index in 0..encoded.units.len() {
		let unit = encoded.unit(index);
		let mut rest = unit;
		let mut qp = None;
		let mut idr = false;
		while let Some(parsed) = parser.next(&mut rest).unwrap() {
			if let Unit::Slice { nal, header, .. } = parsed {
				qp = Some(header.slice_qp);
				idr = nal.type_ == NaluType::SliceIdr;
			}
		}
		if idr {
			let limit = (buffer / 10.0 - fill).max(frame).min(buffer - fill).max(0.0);
			rows.push((index, qp.expect("an IDR slice QP"), unit.len() * 8, limit, fill));
		}
		let next = (fill + unit.len() as f64 * 8.0 - frame).max(0.0);
		fill = if qp == Some(51) {
			next.min(fill.max(buffer))
		} else {
			next
		};
	}
	rows
}

/// The still-source quality at the midpoint rung remains at least the pre-change quarter-window
/// baseline in both rate modes. The thresholds are rounded down by 0.01 dB from that measurement, and High's from its
/// first. Constrained Baseline's on `slides-1080p` is from the scene-change budget, which fixed an inversion.
#[test]
fn kodecs_variable_and_constant_still_sources_preserve_quality() {
	use std::num::{NonZeroU32, NonZeroUsize};

	let minimum = |name: &str, profile| match (name, profile) {
		("screen-720p", Profile::ConstrainedBaseline) => 43.37,
		("screen-720p", Profile::Main) => 47.53,
		("screen-720p", Profile::High) => 47.51,
		("screen-1080p", Profile::ConstrainedBaseline) => 56.83,
		("screen-1080p", Profile::Main) => 56.94,
		("screen-1080p", Profile::High) => 55.96,
		("slides-720p", Profile::ConstrainedBaseline) => 68.93,
		("slides-720p", Profile::Main) => 70.28,
		("slides-720p", Profile::High) => 69.73,
		("slides-1080p", Profile::ConstrainedBaseline) => 76.76,
		("slides-1080p", Profile::Main) => 76.83,
		("slides-1080p", Profile::High) => 75.57,
		_ => panic!("no still-source threshold for {name} {profile:?}"),
	};
	for name in ["screen-720p", "screen-1080p", "slides-720p", "slides-1080p"] {
		let source = Source::open(name).unwrap();
		let pixels = (source.frames[0].width * source.frames[0].height) as u64;
		let target = (8_000_000 * pixels / (1920 * 1080)) as u32;
		for profile in [Profile::ConstrainedBaseline, Profile::Main, Profile::High] {
			for rate in [
				KodecsRate::Variable {
					bitrate: NonZeroU32::new(target).unwrap(),
				},
				KodecsRate::Constant {
					bitrate: NonZeroU32::new(target).unwrap(),
				},
			] {
				let mut config = Config::new(
					source.frames[0].width as u32,
					source.frames[0].height as u32,
					source.fps,
				);
				config.rate = rate;
				config.profile = profile;
				config.threads = NonZeroUsize::MIN;
				let mut encoder = kodecs::Encoder::with_config(config).unwrap();
				let key = source.frames.len() / 2;
				let encoded = encode::encode(
					&mut encoder,
					source.frames.iter().enumerate().map(|(n, frame)| (frame, n == key)),
				)
				.unwrap();
				let quality = metrics::quality(&source.frames, encoded.reconstruction.as_ref().unwrap());
				assert!(
					quality.psnr >= minimum(name, profile),
					"{name} {profile:?} {rate:?}: PSNR {:.3} below baseline {:.3}",
					quality.psnr,
					minimum(name, profile)
				);
			}
		}
	}
}

/// A slide transition must not make a higher variable bitrate lose quality.
/// The stream remains deterministic when the encoder changes its worker count.
#[test]
fn kodecs_variable_slides_rate_is_monotonic_and_deterministic() {
	use std::num::{NonZeroU32, NonZeroUsize};

	let source = Source::open("slides-1080p").unwrap();
	let encode = |target, threads| {
		let frame = &source.frames[0];
		let mut config = Config::new(frame.width as u32, frame.height as u32, source.fps);
		config.rate = KodecsRate::Variable {
			bitrate: NonZeroU32::new(target).unwrap(),
		};
		config.profile = Profile::ConstrainedBaseline;
		config.threads = NonZeroUsize::new(threads).unwrap();
		let mut encoder = kodecs::Encoder::with_config(config).unwrap();
		let key = source.frames.len() / 2;
		encode::encode(
			&mut encoder,
			source.frames.iter().enumerate().map(|(n, frame)| (frame, n == key)),
		)
		.unwrap()
	};

	// Every rung, since a rate-control inversion shows between neighbors.
	let rungs: Vec<u32> = (2..=10).map(|mbits| mbits * 1_000_000).collect();
	let streams: Vec<(f64, Vec<u8>)> = rungs
		.iter()
		.map(|&target| {
			let encoded = encode(target, 1);
			let quality = metrics::quality(&source.frames, encoded.reconstruction.as_ref().unwrap());
			(quality.psnr, encoded.stream)
		})
		.collect();
	for (target, (psnr, stream)) in rungs.iter().zip(&streams) {
		eprintln!("{target}: {} bits, PSNR {psnr:.3}", stream.len() * 8);
	}
	for (pair, target) in streams.windows(2).zip(&rungs[1..]) {
		assert!(
			pair[1].0 >= pair[0].0,
			"PSNR {:.3} at {target} regressed from {:.3}",
			pair[1].0,
			pair[0].0
		);
	}
	let at = |target| &streams[rungs.iter().position(|&rung| rung == target).unwrap()];
	// The measured 69.3 and 76.2 dB, less a margin; held to one frame's bits, they were 57.2 and 48.1.
	assert!(
		at(3_000_000).0 > 68.0,
		"3000k PSNR {:.3} lost slide quality",
		at(3_000_000).0
	);
	assert!(
		at(6_000_000).0 > 75.0,
		"6000k PSNR {:.3} lost slide quality",
		at(6_000_000).0
	);

	let parallel = encode(6_000_000, 4);
	assert_eq!(
		parallel.stream,
		at(6_000_000).1,
		"thread count changed the encoded stream"
	);
}
