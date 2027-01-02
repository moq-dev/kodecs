//! Hardware encode and decode tests for `just vkvideo`. Missing prerequisites fail the tests.
//! `KODECS_VKVIDEO_DEVICE` names a render node to test other than the first.
#![cfg(target_os = "linux")]

use kodecs_vkvideo::{Codec, Color, Config, Device, DeviceSelect, EncodedFrame, Encoder, Error};
use kodecs_vkvideo::{FrameRate, Nv12Frame, RateControl, Timeline};
use std::num::{NonZeroU32, NonZeroU64};

#[path = "gpu/decode.rs"]
mod decode;

#[path = "gpu/producer.rs"]
mod producer;
use producer::{Producer, Share, modifiers};

/// Not a multiple of 16, so the stream crops it.
const SMALL: (usize, usize) = (166, 98);

fn n(value: usize) -> NonZeroU32 {
	NonZeroU32::new(value as u32).unwrap()
}

fn open(codecs: &[Codec]) -> Device {
	let select = std::env::var_os("KODECS_VKVIDEO_DEVICE")
		.map_or(DeviceSelect::Auto, |path| DeviceSelect::RenderNode(path.into()));
	let device = Device::open(&select, codecs).expect("a Vulkan Video encoder");
	eprintln!("encoding on {}", device.name());
	device
}

fn config(codec: Codec, (width, height): (usize, usize)) -> Config {
	Config::new(
		codec,
		n(width),
		n(height),
		FrameRate::new(n(30), n(1)),
		RateControl::cbr(NonZeroU64::new(2_000_000).unwrap()),
	)
	.unwrap()
}

/// A picture as planar 4:2:0.
struct Yuv {
	y: Vec<u8>,
	cb: Vec<u8>,
	cr: Vec<u8>,
}

/// A diagonal luma ramp under two chroma ramps, moving with `i`.
fn pattern((width, height): (usize, usize), i: usize) -> Yuv {
	let plane = |width: usize, height: usize, sample: &dyn Fn(usize, usize) -> usize| {
		(0..width * height)
			.map(|at| sample(at % width, at / width) as u8)
			.collect()
	};
	Yuv {
		y: plane(width, height, &|x, y| 40 + (x + 2 * y + 4 * i) % 160),
		cb: plane(width / 2, height / 2, &|x, _| 60 + (x + i) / 2 % 128),
		cr: plane(width / 2, height / 2, &|_, y| 190 - (y + i) / 2 % 128),
	}
}

fn nv12(picture: &Yuv) -> Vec<u8> {
	let mut out = picture.y.clone();
	for (cb, cr) in picture.cb.iter().zip(&picture.cr) {
		out.extend([cb, cr]);
	}
	out
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
	assert_eq!(a.len(), b.len());
	let error: u64 = a.iter().zip(b).map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2)).sum();
	10.0 * (255.0f64.powi(2) * a.len() as f64 / error.max(1) as f64).log10()
}

/// Decodes whole access units with this workspace's decoder, one picture each.
fn decode_h264(frames: &[EncodedFrame], size: (usize, usize)) -> Vec<Yuv> {
	let mut decoder = kodecs_h264::Decoder::new();
	let mut out = Vec::new();
	for frame in frames {
		let unit = decoder.decode_access_unit(&frame.payload, frame.timestamp).unwrap();
		assert!(
			unit.picture && unit.lost.is_none() && unit.abandoned.is_none(),
			"{unit:?}"
		);
		// The stream says it reorders nothing, so each picture is due at once.
		let picture = decoder.next_picture().expect("a picture without delay");
		assert_eq!(picture.tag(), frame.timestamp);
		assert_eq!((picture.width(), picture.height()), size);
		let planes = picture.planes();
		let copy = |plane: kodecs_h264::PlaneRef<'_>| {
			plane
				.data
				.chunks(plane.stride)
				.take(plane.height)
				.flat_map(|row| &row[..plane.width])
				.copied()
				.collect()
		};
		out.push(Yuv {
			y: copy(planes.y),
			cb: copy(planes.cb),
			cr: copy(planes.cr),
		});
	}
	assert_eq!(decoder.flush(), None);
	assert!(decoder.next_picture().is_none());
	out
}

/// Decodes a stream with FFmpeg's software decoder, failing on anything it complains of.
fn decode_ffmpeg(codec: Codec, frames: &[EncodedFrame], size: (usize, usize)) -> Vec<Yuv> {
	let units: Vec<&[u8]> = frames.iter().map(|f| f.payload.as_ref()).collect();
	ffmpeg_oracle(codec, &units, size)
}

fn ffmpeg_oracle(codec: Codec, frames: &[&[u8]], (width, height): (usize, usize)) -> Vec<Yuv> {
	use std::io::Write;
	use std::process::{Command, Stdio};
	let format = if codec == Codec::H264 { "h264" } else { "hevc" };
	let mut ffmpeg = Command::new("ffmpeg")
		.args([
			"-hide_banner",
			"-loglevel",
			"warning",
			"-xerror",
			"-err_detect",
			"explode",
		])
		.args(["-f", format, "-i", "pipe:0", "-fps_mode", "passthrough"])
		.args(["-f", "rawvideo", "-pix_fmt", "yuv420p", "pipe:1"])
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.expect("FFmpeg");
	let mut input = ffmpeg.stdin.take().unwrap();
	let output = std::thread::scope(|scope| {
		let write = scope.spawn(move || frames.iter().try_for_each(|frame| input.write_all(frame)));
		let output = ffmpeg.wait_with_output().unwrap();
		write.join().unwrap().unwrap();
		output
	});
	let errors = String::from_utf8_lossy(&output.stderr);
	assert!(output.status.success() && errors.is_empty(), "FFmpeg: {errors}");
	let (luma, chroma) = (width * height, width * height / 4);
	assert_eq!(output.stdout.len(), frames.len() * (luma + 2 * chroma));
	output
		.stdout
		.chunks_exact(luma + 2 * chroma)
		.map(|frame| Yuv {
			y: frame[..luma].to_vec(),
			cb: frame[luma..luma + chroma].to_vec(),
			cr: frame[luma + chroma..].to_vec(),
		})
		.collect()
}

/// Parses each access unit, following its references as a decoder does.
fn parse_h265(frames: &[EncodedFrame], (width, height): (usize, usize)) {
	use kodecs_h265::{PocTracker, SliceType, Unit, dpb};
	let mut parser = kodecs_h265::Parser::new(1 << 22);
	let mut buffer = dpb::Dpb::<u64>::new();
	let mut tracker = PocTracker::new();
	let mut output = Vec::new();
	let mut number = 0;
	for frame in frames {
		number = if frame.keyframe { 0 } else { number + 1 };
		let mut rest = &frame.payload[..];
		let (mut sets, mut slices) = (0, 0);
		while let Some(unit) = parser.next(&mut rest).unwrap() {
			match unit {
				Unit::Vps { .. } | Unit::Pps { .. } => sets += 1,
				Unit::Sps { sps, .. } => {
					sets += 1;
					// The window is in chroma samples.
					let crop = sps.conformance_window.expect("a cropped picture");
					let right = 2 * (crop.left + crop.right) as usize;
					let bottom = 2 * (crop.top + crop.bottom) as usize;
					assert_eq!(usize::from(sps.pic_width_in_luma_samples) - right, width);
					assert_eq!(usize::from(sps.pic_height_in_luma_samples) - bottom, height);
				}
				Unit::Slice { nalu, header, sps, .. } => {
					slices += 1;
					assert_eq!(nalu.kind(), if frame.keyframe { 19 } else { 1 });
					assert_eq!(header.type_ == SliceType::I, frame.keyframe);
					let (poc, update) = tracker
						.derive(&nalu, &header, sps.log2_max_pic_order_cnt_lsb_minus4)
						.unwrap();
					assert_eq!(poc.pic_order_cnt, number);
					let picture = dpb::Picture {
						nalu_type: nalu.kind(),
						no_rasl_output_flag: poc.no_rasl_output_flag,
						pic_order_cnt_val: poc.pic_order_cnt as i32,
						no_output_of_prior_pics_flag: poc.no_output_of_prior_pics_flag,
						pic_output_flag: header.pic_output_flag,
						short_term_ref_pic_set_size_bits: 0,
					};
					if frame.keyframe {
						buffer.configure(dpb::MAX_FRAMES, &sps).unwrap();
					}
					let (rps, out) = buffer.prepare_picture(picture, poc, &header, &sps).unwrap();
					output.extend(out.into_iter().map(|it| it.handle));
					if !frame.keyframe {
						let [list, _] = buffer.lists(&rps, &header).unwrap();
						let reference = list[0].as_ref().expect("the last picture");
						assert_eq!(i64::from(reference.poc), number - 1);
					}
					let out = buffer.store_picture(picture, frame.timestamp).unwrap();
					output.extend(out.into_iter().map(|it| it.handle));
					tracker.commit(update);
				}
				_ => {}
			}
		}
		assert_eq!((sets, slices), (if frame.keyframe { 3 } else { 0 }, 1));
	}
	output.extend(buffer.drain().into_iter().map(|it| it.handle));
	assert!(output.is_sorted());
	assert_eq!(output.len(), frames.len());
}

/// Encodes twelve frames, retuning the bitrate at the fourth and cutting at the seventh, with
/// `depth` frames in flight throughout.
fn encode_cpu_depth(
	device: &Device,
	codec: Codec,
	size: (usize, usize),
	depth: usize,
) -> (Vec<Yuv>, Vec<EncodedFrame>) {
	let cfg = config(codec, size).with_queue_depth(std::num::NonZeroUsize::new(depth).unwrap());
	let mut encoder = Encoder::new(device, cfg).unwrap();
	let applied = encoder.applied().clone();
	eprintln!("{codec:?} depth={depth} {applied:?}");
	assert!(applied.coded_width as usize >= size.0 && applied.coded_height as usize >= size.1);
	let sources: Vec<_> = (0..12).map(|i| pattern(size, i)).collect();
	let mut frames = Vec::new();
	for (i, source) in sources.iter().enumerate() {
		if i == 4 {
			let past = NonZeroU64::new(applied.max_bitrate + 1).unwrap();
			assert!(matches!(encoder.set_bitrate(past), Err(Error::Unsupported(_))));
			encoder.set_bitrate(NonZeroU64::new(1_000_000).unwrap()).unwrap();
			assert_eq!(encoder.config().rate_control.bitrate.get(), 1_000_000);
		}
		let bytes = nv12(source);
		let frame = Nv12Frame::packed(&bytes, size.0, size.1).unwrap();
		let keyframe = i == 7;
		if i >= depth {
			let refused = encoder.submit_nv12(frame, i as u64, keyframe);
			assert!(matches!(refused, Err(Error::QueueFull)));
			frames.push(encoder.receive().unwrap().unwrap());
		}
		encoder.submit_nv12(frame, i as u64, keyframe).unwrap();
	}
	encoder.flush().unwrap();
	while let Some(frame) = encoder.receive().unwrap() {
		frames.push(frame);
	}
	assert_eq!(frames.len(), sources.len());
	let headers = encoder.parameter_sets();
	for (i, frame) in frames.iter().enumerate() {
		assert_eq!(frame.timestamp, i as u64);
		assert_eq!(frame.keyframe, i == 0 || i == 7);
		assert_eq!(frame.payload.starts_with(&headers), frame.keyframe);
	}
	(sources, frames)
}

fn encode_cpu(device: &Device, codec: Codec, size: (usize, usize)) -> (Vec<Yuv>, Vec<EncodedFrame>) {
	encode_cpu_depth(device, codec, size, Encoder::MAX_IN_FLIGHT)
}

fn assert_close(sources: &[Yuv], decoded: &[Yuv], least: f64) {
	assert_eq!(sources.len(), decoded.len());
	for (i, (source, decoded)) in sources.iter().zip(decoded).enumerate() {
		let quality = [
			psnr(&source.y, &decoded.y),
			psnr(&source.cb, &decoded.cb),
			psnr(&source.cr, &decoded.cr),
		];
		eprintln!("frame {i}: PSNR {quality:.1?} dB");
		assert!(
			quality.iter().all(|&it| it > least),
			"frame {i} decodes to other pixels"
		);
	}
}

/// Bitrate enough that only a wrong picture comes out below it.
const CPU_PSNR: f64 = 32.0;

#[test]
#[ignore = "requires Vulkan Video GPU"]
fn cpu_nv12_h264_round_trips() {
	let device = open(&[Codec::H264]);
	assert!(!device.encodes(Codec::H265));
	assert!(Encoder::new(&device, config(Codec::H265, SMALL)).is_err());
	for size in [SMALL, (640, 360)] {
		let (sources, frames) = encode_cpu(&device, Codec::H264, size);
		assert_close(&sources, &decode_h264(&frames, size), CPU_PSNR);
		// A viewer can join at the forced cut.
		assert_close(&sources[7..], &decode_h264(&frames[7..], size), CPU_PSNR);
	}
}

#[test]
#[ignore = "requires Vulkan Video GPU"]
fn cpu_nv12_h265_parses() {
	let device = open(&[Codec::H265]);
	let (_, frames) = encode_cpu(&device, Codec::H265, SMALL);
	parse_h265(&frames, SMALL);
	parse_h265(&frames[7..], SMALL);
}

/// The configured GOP cuts on its own, and nothing depends on the pictures before it.
#[test]
#[ignore = "requires Vulkan Video GPU"]
fn the_gop_places_idr_pictures() {
	let device = open(&[Codec::H264]);
	let mut encoder = Encoder::new(&device, config(Codec::H264, SMALL).with_gop(n(4))).unwrap();
	let bytes = nv12(&pattern(SMALL, 0));
	let frame = Nv12Frame::packed(&bytes, SMALL.0, SMALL.1).unwrap();
	let keyframes: Vec<_> = (0..12)
		.filter(|&i| {
			// A forced cut starts the count over.
			let keyframe = i == 6;
			encoder.encode_nv12(frame, i, keyframe).unwrap().keyframe
		})
		.collect();
	assert_eq!(keyframes, [0, 4, 6, 10]);
}

/// Dropping an encoder with pictures in flight waits for them.
#[test]
#[ignore = "requires Vulkan Video GPU"]
fn dropping_drains_the_queue() {
	let device = open(&[Codec::H264]);
	let bytes = nv12(&pattern(SMALL, 0));
	let frame = Nv12Frame::packed(&bytes, SMALL.0, SMALL.1).unwrap();
	for depth in [1usize, 2, 4] {
		let cfg = config(Codec::H264, SMALL).with_queue_depth(std::num::NonZeroUsize::new(depth).unwrap());
		for _ in 0..4 {
			let mut encoder = Encoder::new(&device, cfg.clone()).unwrap();
			for ts in 0..depth {
				encoder.submit_nv12(frame, ts as u64, false).unwrap();
			}
		}
	}
}

/// Configurable pipeline depths beyond two encode cleanly with sync validation enabled.
#[test]
#[ignore = "requires Vulkan Video GPU"]
fn configurable_depths_round_trip() {
	let device = open(&[Codec::H264, Codec::H265]);
	for depth in [1usize, 3, 4] {
		let (sources, frames) = encode_cpu_depth(&device, Codec::H264, SMALL, depth);
		assert_close(&sources, &decode_h264(&frames, SMALL), CPU_PSNR);
		let (_, hevc) = encode_cpu_depth(&device, Codec::H265, SMALL, depth);
		parse_h265(&hevc, SMALL);
	}
}

const SOURCE: (usize, usize) = (320, 192);

/// Four flat quadrants, whose red falls with each capture.
fn quadrants(capture: usize) -> Vec<u8> {
	let mut bgra = Vec::new();
	for y in 0..SOURCE.1 {
		for x in 0..SOURCE.0 {
			let [red, green, blue] = quadrant(capture, x >= SOURCE.0 / 2, y >= SOURCE.1 / 2);
			bgra.extend([blue, green, red, 255]);
		}
	}
	bgra
}

fn quadrant(capture: usize, right: bool, bottom: bool) -> [u8; 3] {
	[
		240 - capture as u8 * 20,
		if right { 180 } else { 0 },
		if bottom { 220 } else { 0 },
	]
}

/// Checks each quadrant's middle against BT.709 worked out apart from the shader's coefficients.
fn assert_quadrants(decoded: &[Yuv], (width, height): (usize, usize)) {
	for (capture, picture) in decoded.iter().enumerate() {
		for (right, bottom) in [(false, false), (true, false), (false, true), (true, true)] {
			let [r, g, b] = quadrant(capture, right, bottom).map(|it| f64::from(it) / 255.0);
			let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
			let expected = [
				16.0 + 219.0 * luma,
				128.0 + 224.0 * (b - luma) / 1.8556,
				128.0 + 224.0 * (r - luma) / 1.5748,
			];
			let x = width / 4 + if right { width / 2 } else { 0 };
			let y = height / 4 + if bottom { height / 2 } else { 0 };
			let chroma = y / 2 * (width / 2) + x / 2;
			let actual = [picture.y[y * width + x], picture.cb[chroma], picture.cr[chroma]];
			for (actual, expected) in actual.into_iter().zip(expected) {
				assert!(
					(f64::from(actual) - expected).abs() < 6.0,
					"capture {capture} at {x},{y}: {actual} rather than {expected:.1}"
				);
			}
		}
	}
}

/// One producer image feeds both codecs at two sizes on a shared device. Its timeline orders each
/// capture on the GPU alone, so a missed wait or early release shows another capture's red.
fn encode_external(device: &Device, share: Share) -> Vec<(Codec, (usize, usize), Vec<EncodedFrame>)> {
	let mut producer = Producer::new(device, n(SOURCE.0), n(SOURCE.1), share);
	// SAFETY: the producer exports what `import` asks for, and hands it over as described there.
	let mut image = unsafe { device.import(producer.export()) }.unwrap();
	assert_eq!((image.width() as usize, image.height() as usize), SOURCE);
	let mut streams: Vec<_> = [Codec::H264, Codec::H265]
		.into_iter()
		.flat_map(|codec| [SOURCE, SMALL].map(|size| (codec, size)))
		.map(|(codec, size)| {
			let config = config(codec, size).with_color(Color::BT709);
			(codec, size, Encoder::new(device, config).unwrap(), Vec::new())
		})
		.collect();
	assert!(matches!(
		streams[0].2.submit_imported(&image, 0, false),
		Err(Error::InvalidFrame(_))
	));
	for capture in 0..6 {
		let ready = 2 * capture as u64 + 1;
		producer.upload(&quadrants(capture), ready);
		image.acquire(Some(ready)).unwrap();
		for (.., encoder, _) in &mut streams {
			encoder.submit_imported(&image, capture as u64, false).unwrap();
		}
		// The next upload waits for this on the GPU, before any encode is received.
		image.release(Some(ready + 1)).unwrap();
		for (.., encoder, frames) in &mut streams {
			frames.push(encoder.receive().unwrap().unwrap());
		}
	}
	// Neither a stale value nor a missing one may be handed over.
	assert!(matches!(image.acquire(Some(12)), Err(Error::InvalidFrame(_))));
	assert!(matches!(image.acquire(None), Err(Error::InvalidFrame(_))));
	let (.., encoder, frames) = &mut streams[0];
	producer.upload(&quadrants(6), 13);
	let handoff = Timeline {
		ready: 13,
		complete: 14,
	};
	frames.push(encoder.encode_external(&mut image, Some(handoff), 6, false).unwrap());
	image.wait_release().unwrap();
	drop(image);
	streams
		.into_iter()
		.map(|(codec, size, _, frames)| (codec, size, frames))
		.collect()
}

#[test]
#[ignore = "requires Vulkan Video GPU"]
fn external_bgra_round_trips() {
	let device = open(&[Codec::H264, Codec::H265]);
	for (codec, size, frames) in encode_external(&device, Share::Opaque) {
		match codec {
			Codec::H264 => assert_quadrants(&decode_h264(&frames, size), size),
			_ => assert_eq!(frames.len(), 6),
		}
	}
}

/// Every tiling the driver shares.
#[test]
#[ignore = "requires Vulkan Video GPU"]
fn external_dma_buf_round_trips() {
	let device = open(&[Codec::H264, Codec::H265]);
	let modifiers = modifiers(&device, n(SOURCE.0), n(SOURCE.1));
	assert!(!modifiers.is_empty());
	for (modifier, planes) in modifiers {
		eprintln!("modifier {modifier:#x} with {planes} planes");
		for (codec, size, frames) in encode_external(&device, Share::DmaBuf(modifier)) {
			if codec == Codec::H264 {
				assert_quadrants(&decode_h264(&frames, size), size);
			}
		}
	}
}

/// FFmpeg independently decodes both encoders’ output.
#[test]
#[ignore = "requires Vulkan Video GPU and FFmpeg"]
fn ffmpeg_decodes_the_same_pictures() {
	let device = open(&[Codec::H264, Codec::H265]);
	for codec in [Codec::H264, Codec::H265] {
		for size in [SMALL, (640, 360)] {
			let (sources, frames) = encode_cpu(&device, codec, size);
			assert_close(&sources, &decode_ffmpeg(codec, &frames, size), CPU_PSNR);
			assert_close(&sources[7..], &decode_ffmpeg(codec, &frames[7..], size), CPU_PSNR);
		}
	}
	for (codec, size, frames) in encode_external(&device, Share::Opaque) {
		assert_quadrants(&decode_ffmpeg(codec, &frames, size), size);
	}
}
