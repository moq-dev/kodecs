//! Prints each encoder's BD-rate against x264 `medium` on one thread (`lineup::ANCHOR`), on
//! every raw source, by PSNR, SSIM, and VMAF: `just compression`.
//!
//! `just compression [mode] [source]` prints only the mode named as the tables are (`live`,
//! `live-qp`, or `intra`) and the sources whose names start with `source`, such as `camera`.
//!
//! `just compression speed [source] [threads]` instead prints how long kodecs-h264 takes a picture
//! at live bitrates, with the quality it reaches, on one thread or each of the comma-separated
//! counts given, such as `1,2,4,8`.
//!
//! Live streams use each source's bitrate ladder. The fixed-QP tables compare streams with P
//! pictures and streams with every picture intra. FFmpeg decodes each stream for scoring.
//! A negative BD-rate spends fewer bits than the anchor for the same quality.
//! Encoders on one thread code the same streams on any host, so the tables are
//! deterministic per build; x264's sliced threads run on every core, whose slices cost the
//! compression they report.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::num::{NonZeroU32, NonZeroUsize};
use std::time::{Duration, Instant};

use kodecs_h264::encode::{Config, Rate};
use kodecs_h264_harness::metrics::{self, Point};
use kodecs_h264_harness::source::{self, Frame, Source};
use kodecs_h264_harness::{Encoder, encode, kodecs};
use kodecs_h264_reference::lineup::{self, ANCHOR, Codec, Mode, Threads};
use kodecs_h264_reference::{ffmpeg::Ffmpeg, vmaf};

/// A curve's points by PSNR, SSIM in dB, and VMAF.
struct Curve {
	psnr: Vec<Point>,
	ssim: Vec<Point>,
	vmaf: Vec<Point>,
}

/// Encodes `source` at every rung of `mode`, a rung a thread, and scores each stream.
fn curve(codec: Codec, mode: Mode, source: &Source, threads: Threads) -> Curve {
	let seconds = source.frames.len() as f64 * f64::from(source.fps.1) / f64::from(source.fps.0);
	let rungs: Vec<(f64, metrics::Quality, f64)> = std::thread::scope(|scope| {
		let rungs: Vec<_> = mode
			.rungs(source)
			.into_iter()
			.map(|rate| {
				scope.spawn(move || {
					let settings = lineup::settings(source, mode, rate, threads);
					let mut encoder = codec.open(&settings).expect("encoder opens");
					let encoded =
						encode::encode(encoder.as_mut(), source.frames.iter().map(|f| (f, false))).expect("encodes");
					let decoded = encode::decode(&encoded, &mut Ffmpeg::new().expect("FFmpeg opens")).expect("decodes");
					let quality = metrics::quality(&source.frames, &decoded);
					let vmaf = vmaf::score(&source.frames, &decoded, 1).expect("VMAF scores");
					(encoded.stream.len() as f64 * 8.0 / seconds, quality, vmaf)
				})
			})
			.collect();
		rungs
			.into_iter()
			.map(|rung| rung.join().expect("a rung encodes"))
			.collect()
	});
	let points = |quality: fn(&(f64, metrics::Quality, f64)) -> f64| {
		rungs
			.iter()
			.map(|rung| Point {
				rate: rung.0,
				quality: quality(rung),
			})
			.collect()
	};
	Curve {
		psnr: points(|rung| rung.1.psnr),
		ssim: points(|rung| rung.1.ssim_db()),
		vmaf: points(|rung| rung.2),
	}
}

/// Times a picture's encode over this many passes and keeps its fastest: the stream is the same
/// each time, so whatever a slower pass adds is the host's.
const PASSES: usize = 3;

/// Prints kodecs-h264's time a picture on `source` at a variable bitrate and on `threads` threads,
/// with a second IDR picture halfway, and the bitrate and PSNR it reaches.
fn speed(source: &Source, bitrate: u32, threads: NonZeroUsize) {
	let frame = &source.frames[0];
	let mut config = Config::new(frame.width as u32, frame.height as u32, source.fps);
	config.rate = Rate::Variable {
		bitrate: NonZeroU32::new(bitrate).expect("a positive bitrate"),
	};
	config.threads = threads;
	let key = source.frames.len() / 2;
	let mut fastest = vec![Duration::MAX; source.frames.len()];
	let mut stream = Vec::new();
	let mut decoded = Vec::new();
	for _ in 0..PASSES {
		let mut encoder = kodecs::Encoder::with_config(config).expect("encoder opens");
		stream.clear();
		decoded.clear();
		for (id, (frame, fastest)) in source.frames.iter().zip(&mut fastest).enumerate() {
			let picture = frame.picture(id as u64);
			let start = Instant::now();
			encoder.send(&picture, id == key).expect("encodes");
			*fastest = start.elapsed().min(*fastest);
			let chunk = encoder.receive().expect("encodes").expect("an access unit a frame");
			stream.extend_from_slice(chunk.data);
			decoded.push(Frame::copy(&chunk.reconstruction.expect("a reconstruction")));
		}
	}
	let ms = |time: Duration| 1000.0 * time.as_secs_f64();
	let idr = ms(fastest[0] + fastest[key]) / 2.0;
	let mut p: Vec<_> = (1..fastest.len())
		.filter(|&id| id != key)
		.map(|id| ms(fastest[id]))
		.collect();
	p.sort_by(f64::total_cmp);
	let seconds = source.frames.len() as f64 * f64::from(source.fps.1) / f64::from(source.fps.0);
	// Tells whether two builds wrote the same stream.
	let mut hash = DefaultHasher::new();
	stream.hash(&mut hash);
	println!(
		"{:<20} {threads:>7} {:>7.1} {:>7.1} {:>7.1} {:>7.1} {:>8.0} {:>8.2}   {:016x}",
		format!("{}/{}k", source.name, bitrate / 1000),
		p.iter().sum::<f64>() / p.len() as f64,
		p[p.len() / 2],
		p[p.len() - 1],
		idr,
		8.0 * stream.len() as f64 / seconds / 1000.0,
		metrics::quality(&source.frames, &decoded).psnr,
		hash.finish(),
	);
}

/// [`speed`] on every one of `sources`, at two bitrates a live call or stream picks for its size.
fn speeds(sources: &[String], threads: &[NonZeroUsize]) {
	println!("speed: kodecs-h264's ms a picture at a variable bitrate, each picture's fastest of {PASSES} passes");
	println!();
	println!(
		"{:<20} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8} {:>8}   stream",
		"source/bitrate", "threads", "P mean", "P mid", "P max", "IDR", "kbit/s", "PSNR"
	);
	for name in sources {
		let source = Source::open(name).unwrap_or_else(|err| panic!("reading {name}: {err}"));
		let bitrates = if source.frames[0].height > 720 {
			[3_000_000, 6_000_000]
		} else {
			[1_500_000, 3_000_000]
		};
		for bitrate in bitrates {
			for &threads in threads {
				speed(&source, bitrate, threads);
			}
		}
	}
	println!();
}

fn main() {
	let mut args = std::env::args().skip(1);
	let (only_mode, only_source, threads) = (args.next(), args.next(), args.next());
	let timing = only_mode.as_deref() == Some("speed");
	assert!(
		args.next().is_none() && (timing || threads.is_none()),
		"usage: compression [mode] [source], or compression speed [source] [threads]"
	);
	let sources: Vec<_> = source::sources()
		.into_iter()
		.filter(|name| only_source.as_ref().is_none_or(|only| name.starts_with(only.as_str())))
		.collect();
	assert!(!sources.is_empty(), "no sources match {only_source:?}");
	if timing {
		let threads: Vec<_> = threads
			.as_deref()
			.unwrap_or("1")
			.split(',')
			.map(|count| count.parse().expect("a number of threads"))
			.collect();
		speeds(&sources, &threads);
		return;
	}
	let modes: Vec<_> = [Mode::Live, Mode::LiveQp, Mode::Intra]
		.into_iter()
		.filter(|mode| only_mode.as_ref().is_none_or(|only| *only == mode.to_string()))
		.collect();
	assert!(!modes.is_empty(), "no mode matches {only_mode:?}");
	for mode in modes {
		println!("{mode}: BD-rate against {ANCHOR} on one thread; negative spends fewer bits for the same quality");
		println!();
		println!(
			"{:<40} {:>8} {:>8} {:>8}",
			"encoder/source/threads", "PSNR", "SSIM", "VMAF"
		);
		for name in &sources {
			let source = Source::open(name).unwrap_or_else(|err| panic!("reading {name}: {err}"));
			let anchor = curve(ANCHOR, mode, &source, Threads::One);
			for (codec, threads) in mode.codecs() {
				let row = format!("{codec}/{name}/{threads}");
				let measured;
				let test = if codec == ANCHOR && threads == Threads::One {
					&anchor
				} else {
					measured = curve(codec, mode, &source, threads);
					&measured
				};
				let rate = |anchor: &[Point], test: &[Point], measure: &str| {
					let rate = metrics::bd_rate(anchor, test).unwrap_or_else(|| {
						panic!("{row}: no {measure} BD-rate, as a curve keeps under two points or they don't overlap: {test:?} against {anchor:?}")
					});
					format!("{:+.1}%", 100.0 * rate)
				};
				println!(
					"{row:<40} {:>8} {:>8} {:>8}",
					rate(&anchor.psnr, &test.psnr, "PSNR"),
					rate(&anchor.ssim, &test.ssim, "SSIM"),
					rate(&anchor.vmaf, &test.vmaf, "VMAF"),
				);
			}
		}
		println!();
	}
}
