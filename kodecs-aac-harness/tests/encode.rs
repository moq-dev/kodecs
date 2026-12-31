//! What the encoder writes, read back by `kodecs-aac` and by FFmpeg 9.0.
#![forbid(unsafe_code)]

use kodecs_aac::{AdtsConfig, AdtsDecoder, ChannelLayout, Decoder, Encoder, SampleRate, parse_adts};
use kodecs_aac_harness::{
	fixtures::{clicks, music, onsets, speech, stereo},
	loas,
	quality::{Quality, compare, snr},
};
use std::{
	f64::consts::TAU,
	io::Write,
	process::{Command, Stdio},
};

#[path = "../../kodecs-aac/tests/data/loud.rs"]
mod loud;

const RATES: [u32; 12] = [
	8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 64000, 88200, 96000,
];

const LAYOUTS: [ChannelLayout; 7] = [
	ChannelLayout::Mono,
	ChannelLayout::Stereo,
	ChannelLayout::Surround30,
	ChannelLayout::Surround40,
	ChannelLayout::Surround50,
	ChannelLayout::Surround51,
	ChannelLayout::Surround71,
];

/// The channels that count towards the bits a decoder has to buffer.
fn full(layout: ChannelLayout) -> usize {
	match layout {
		ChannelLayout::Surround51 | ChannelLayout::Surround71 => layout.channels() - 1,
		_ => layout.channels(),
	}
}

/// Checks each unit against the cap, and all so far against the bitrates that they had.
struct Stream {
	encoder: Encoder,
	units: Vec<Vec<u8>>,
	/// Bits times the rate, that were spent and that were there.
	spent: u64,
	allowed: u64,
}

impl Stream {
	fn new(rate: u32, layout: ChannelLayout, bitrate: u32) -> Self {
		let encoder = Encoder::new(SampleRate::try_from(rate).unwrap(), layout, bitrate).unwrap();
		assert_eq!(encoder.max_packet_len(), full(layout) * 6144 / 8);
		Self {
			encoder,
			units: Vec::new(),
			spent: 0,
			allowed: 0,
		}
	}

	fn push(&mut self, samples: &[f32]) {
		let mut unit = vec![0; self.encoder.max_packet_len()];
		let length = self.encoder.encode_interleaved(samples, &mut unit).unwrap();
		unit.truncate(length);
		self.units.push(unit);
		self.spent += 8 * length as u64 * u64::from(self.encoder.sample_rate());
		self.allowed += 1024 * u64::from(self.encoder.bitrate());
		assert!(self.spent <= self.allowed, "spends more than its bitrate");
	}

	/// The whole input, and then the frame of silence that brings out its end.
	fn all(&mut self, pcm: &[f32]) {
		let size = 1024 * self.encoder.layout().channels();
		assert_eq!(pcm.len() % size, 0);
		for frame in pcm.chunks(size) {
			self.push(frame);
		}
		self.push(&vec![0.0; size]);
	}

	/// What `kodecs-aac` makes of it, in the order of the input, from the first unit on.
	fn decode(&self) -> Vec<f32> {
		let channels = self.encoder.layout().channels();
		let mut decoder = Decoder::new(&self.encoder.config()).unwrap();
		let config = decoder.config();
		assert_eq!(
			(config.rate, usize::from(config.channels)),
			(self.encoder.sample_rate(), channels)
		);
		let size = decoder.frame_len() * channels;
		let mut out = vec![0.0; size * self.units.len()];
		for (unit, frame) in self.units.iter().zip(out.chunks_exact_mut(size)) {
			assert_eq!(decoder.decode_interleaved(unit, frame), Ok(1024));
		}
		out
	}
}

fn channel(pcm: &[f32], channels: usize, index: usize) -> Vec<f32> {
	pcm[index..].iter().step_by(channels).copied().collect()
}

/// A tone for each channel, of its own frequency, and low enough for the LFE.
fn tones(rate: u32, layout: ChannelLayout, frames: usize) -> Vec<f32> {
	let channels = layout.channels();
	let line = f64::from(rate) / 2048.0;
	(0..1024 * frames * channels)
		.map(|i| {
			let (t, index) = ((i / channels) as f64 / f64::from(rate), i % channels);
			let lines = if index == 3 && channels >= 6 {
				4.4
			} else {
				20.3 + 9.0 * index as f64
			};
			(0.3 * (TAU * lines * line * t).sin()) as f32
		})
		.collect()
}

#[test]
fn every_layout_at_every_rate() {
	for layout in LAYOUTS {
		let channels = layout.channels();
		for rate in RATES {
			let pcm = tones(rate, layout, 10);
			let mut stream = Stream::new(rate, layout, 2 * rate * full(layout) as u32);
			stream.all(&pcm);
			let mut planar =
				Encoder::new(SampleRate::try_from(rate).unwrap(), layout, stream.encoder.bitrate()).unwrap();
			for (frame, unit) in pcm.chunks(1024 * channels).zip(&stream.units) {
				let planes: Vec<_> = (0..channels).map(|it| channel(frame, channels, it)).collect();
				let planes: Vec<_> = planes.iter().map(Vec::as_slice).collect();
				let mut other = vec![0; planar.max_packet_len()];
				let length = planar.encode_planar(&planes, &mut other).unwrap();
				assert!(other[..length] == *unit, "{layout:?} at {rate} Hz");
			}
			let decoded = stream.decode();
			let decoded = &decoded[Encoder::PRIMING * channels..];
			for index in 0..channels {
				let snr = snr(&channel(&pcm, channels, index), &channel(decoded, channels, index));
				assert!(snr > 25.0, "{layout:?} at {rate} Hz, channel {index}: {snr:.1} dB");
			}
		}
	}
}

#[test]
fn an_impulse_comes_out_after_the_priming() {
	for at in [0, 1, 700, 1023, 1024, 1500, 3000] {
		let mut pcm = vec![0.0; 4096];
		pcm[at] = 0.9;
		let mut stream = Stream::new(48000, ChannelLayout::Mono, 200_000);
		stream.all(&pcm);
		let decoded = stream.decode();
		let loudest = (0..decoded.len()).max_by(|&a, &b| decoded[a].abs().total_cmp(&decoded[b].abs()));
		assert_eq!(loudest, Some(at + Encoder::PRIMING));
	}
}

#[test]
fn the_loudest_noise_stays_under_the_cap_and_uses_it() {
	let mut seed = 1u32;
	let pcm: Vec<f32> = (0..12 * 1024 * 8)
		.map(|_| {
			seed = seed.wrapping_mul(0x915f_77f5).wrapping_add(1);
			if seed >> 31 == 0 { 1.0 } else { -1.0 }
		})
		.collect();
	for layout in LAYOUTS {
		for rate in RATES {
			let (_, most) = Encoder::bitrates(SampleRate::try_from(rate).unwrap(), layout).into_inner();
			let mut stream = Stream::new(rate, layout, most);
			for frame in pcm.chunks_exact(1024 * layout.channels()).take(5) {
				// `Encoder` writes nothing past the size that `Stream` checks.
				stream.push(frame);
			}
			let used = stream.spent as f64 / stream.allowed as f64;
			assert!(used > 0.8, "{layout:?} at {rate} Hz uses {used:.2}");
			stream.decode();
		}
	}
}

#[test]
fn attacks_that_follow_each_other() {
	let rate = 16000;
	// Late in two or three frames in a row, and in every other one.
	let onsets = [10, 11, 20, 21, 22, 30, 32, 34].map(|frame| 1024 * frame + 930);
	let mut pcm = vec![0.0f32; 1024 * 40];
	for at in onsets {
		for (n, it) in pcm[at..at + 1000].iter_mut().enumerate() {
			*it = (0.5 * (-(n as f64) / 60.0).exp() * (n as f64 * 1.3).cos()) as f32;
		}
	}
	let mut stream = Stream::new(rate, ChannelLayout::Mono, 48_000);
	stream.all(&pcm);
	let decoded = &stream.decode()[1024..];
	for at in onsets {
		// The short window that has the attack starts up to 226 samples before it.
		let error = (at - 400..at - 230).fold(0.0f32, |most, i| most.max((decoded[i] - pcm[i]).abs()));
		assert!(error < 1e-4, "{error:.1e} before {at}");
	}
}

#[test]
fn attacks_at_the_lowest_bitrate() {
	for layout in LAYOUTS {
		for rate in RATES {
			let (least, _) = Encoder::bitrates(SampleRate::try_from(rate).unwrap(), layout).into_inner();
			let mut stream = Stream::new(rate, layout, least);
			for frame in 0..40 {
				// Short windows follow a frame whose second half gets loud.
				let loud = |i: usize| frame % 3 == 1 && i >= 700 * layout.channels();
				let pcm: Vec<f32> = (0..1024 * layout.channels())
					.map(|i| if loud(i) { [0.5, -0.5][i / 9 % 2] } else { 0.0 })
					.collect();
				stream.push(&pcm);
			}
			stream.decode();
		}
	}
}

#[test]
fn the_bitrate_moves_while_the_stream_runs() {
	let rate = 48000;
	// Frames until the signal repeats, which is twice at each bitrate.
	let period = 25;
	let frames = 2 * period;
	let layout = ChannelLayout::Stereo;
	let (least, most) = Encoder::bitrates(SampleRate::try_from(rate).unwrap(), layout).into_inner();
	let sweep = [
		128_000, 24_000, 256_000, 48_000, most, 64_000, least, 96_000, 192_000, 32_000,
	];
	// Each has the same to code, so that the results compare.
	let length = 1024 * period;
	let pcm = stereo(&music(rate, length), &speech(rate, length)).repeat(2 * sweep.len());
	let mut stream = Stream::new(rate, layout, 64_000);
	let mut bits = Vec::new();
	for (&bitrate, part) in sweep.iter().zip(pcm.chunks(2048 * frames)) {
		let config = stream.encoder.config();
		stream.encoder.set_bitrate(bitrate).unwrap();
		assert_eq!((stream.encoder.bitrate(), stream.encoder.config()), (bitrate, config));
		let before = stream.spent;
		for frame in part.chunks(2048) {
			stream.push(frame);
		}
		bits.push((stream.spent - before) as f64 / (1024 * frames) as f64);
	}
	stream.push(&[0.0; 2048]);
	let decoded = stream.decode();
	let decoded = &decoded[2048..];
	let mut quality = Vec::new();
	for ((wanted, got), (bitrate, bits)) in pcm
		.chunks(2048 * frames)
		.zip(decoded.chunks(2048 * frames))
		.zip(sweep.iter().zip(&bits))
	{
		// The last frame already overlaps with the next bitrate.
		let settled = 2048 * period..2048 * (frames - 1);
		let snr = snr(&wanted[settled.clone()], &got[settled]);
		// It can spend savings from before, but no more than fit one unit.
		assert!(*bits <= f64::from(*bitrate) + f64::from(most) / frames as f64);
		quality.push((*bitrate, snr));
	}
	// The bitrate is in charge again within these frames, up and down.
	quality.sort_by_key(|it| it.0);
	for pair in quality.windows(2) {
		assert!(pair[0].1 < pair[1].1, "{pair:?}");
	}
}

/// The mean over the channels.
fn quality(pcm: &[f32], decoded: &[f32], channels: usize, rate: u32) -> Quality {
	let parts: Vec<_> = (0..channels)
		.map(|it| {
			compare(
				&channel(pcm, channels, it),
				&channel(decoded, channels, it),
				rate,
				16000f64.min(f64::from(rate) / 2.0),
			)
		})
		.collect();
	let mean = |f: fn(&Quality) -> f64| parts.iter().map(f).sum::<f64>() / channels as f64;
	Quality {
		snr: mean(|it| it.snr),
		lsd: mean(|it| it.lsd),
		nmr: mean(|it| it.nmr),
		disturbed: mean(|it| it.disturbed),
	}
}

struct Fixture {
	name: &'static str,
	rate: u32,
	layout: ChannelLayout,
	bitrate: u32,
	pcm: Vec<f32>,
	/// The least SNR, and the greatest LSD and noise-to-mask ratio, in decibels.
	bounds: [f64; 3],
}

/// The bounds are what the encoder reached when they were set, with about 1 dB of room and 0.3 dB for the LSD.
fn fixtures() -> Vec<Fixture> {
	let length = |rate: u32| rate as usize * 3 / 1024 * 1024;
	let mut all = Vec::new();
	for (rate, bitrate, bounds) in [
		(48000, 64_000, [[51.5, 0.4, -25.4], [22.5, 4.6, 5.9], [16.8, 2.1, 7.2]]),
		(16000, 32_000, [[39.4, 0.8, -17.8], [18.0, 5.1, 6.3], [23.4, 1.6, 1.6]]),
	] {
		let n = length(rate);
		for ((name, pcm), bounds) in [
			("music", music(rate, n)),
			("speech", speech(rate, n)),
			("clicks", clicks(rate, n)),
		]
		.into_iter()
		.zip(bounds)
		{
			let layout = ChannelLayout::Mono;
			all.push(Fixture {
				name,
				rate,
				layout,
				bitrate,
				pcm,
				bounds,
			});
		}
	}
	for (rate, bitrate, bounds) in [
		(44100, 96_000, [[27.4, 2.2, 0.7], [25.7, 3.1, 1.6], [19.2, 0.7, -5.7]]),
		(48000, 128_000, [[30.3, 1.5, -0.7], [27.1, 2.3, 0.1], [19.1, 0.5, -5.4]]),
	] {
		let n = length(rate);
		for ((name, middle, side), bounds) in [
			("music", music(rate, n), speech(rate, n)),
			("speech", speech(rate, n), vec![0.0; n]),
			("clicks", clicks(rate, n), music(rate, n)),
		]
		.into_iter()
		.zip(bounds)
		{
			let layout = ChannelLayout::Stereo;
			let pcm = stereo(&middle, &side);
			all.push(Fixture {
				name,
				rate,
				layout,
				bitrate,
				pcm,
				bounds,
			});
		}
	}
	all
}

#[test]
fn quality_of_music_speech_and_attacks() {
	for it in fixtures() {
		let channels = it.layout.channels();
		let mut stream = Stream::new(it.rate, it.layout, it.bitrate);
		stream.all(&it.pcm);
		let decoded = stream.decode();
		let q = quality(&it.pcm, &decoded[1024 * channels..], channels, it.rate);
		let [snr, lsd, nmr] = it.bounds;
		assert!(
			q.snr > snr && q.lsd < lsd && q.nmr < nmr,
			"{} at {} Hz, {:?}: {q:.2?}",
			it.name,
			it.rate,
			it.layout
		);
		let used = stream.spent as f64 / stream.allowed as f64;
		// Only the pauses between the clicks take less than they get.
		assert!(
			used > if it.name == "clicks" { 0.7 } else { 0.95 },
			"{} uses {used:.2}",
			it.name
		);
	}
}

#[test]
fn an_attack_is_not_heard_before_it_starts() {
	let rate = 48000;
	let pcm = clicks(rate, 1024 * 100);
	let mut stream = Stream::new(rate, ChannelLayout::Mono, 64_000);
	stream.all(&pcm);
	let decoded = &stream.decode()[1024..];
	for at in onsets(rate, pcm.len() - 2048) {
		let level = |range: std::ops::Range<usize>| {
			let error: f64 = range.clone().map(|i| f64::from(decoded[i] - pcm[i]).powi(2)).sum();
			10.0 * (error / range.len() as f64 + 1e-12).log10()
		};
		// Hearing hides what comes in the last few milliseconds before, so leave out 256 samples.
		let (before, after) = (level(at - 1024..at - 256), level(at..at + 512));
		assert!(
			before < -50.0 && before < after - 15.0,
			"{before:.1} dB before {at}, then {after:.1} dB"
		);
	}
}

fn ffmpeg(arguments: &[&str], input: Vec<u8>) -> Vec<u8> {
	let mut child = Command::new("ffmpeg")
		.args(["-nostdin", "-v", "error", "-xerror"])
		.args(arguments)
		.arg("-")
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.expect("requires FFmpeg 9.0");
	let mut stdin = child.stdin.take().unwrap();
	let writer = std::thread::spawn(move || stdin.write_all(&input));
	let output = child.wait_with_output().unwrap();
	writer.join().unwrap().unwrap();
	let errors = String::from_utf8_lossy(&output.stderr);
	assert!(output.status.success() && errors.is_empty(), "{errors}");
	output.stdout
}

fn floats(bytes: &[u8]) -> Vec<f32> {
	bytes.as_chunks().0.iter().map(|&it| f32::from_le_bytes(it)).collect()
}

/// FFmpeg has to read our streams as `kodecs-aac` does, to within the accuracy of ISO/IEC 14496-26.
fn compare_decoders(stream: &Stream, name: &str) {
	let [first, second, ..] = stream.encoder.config();
	let bytes = stream
		.units
		.iter()
		.flat_map(|it| loas::frame([first, second], it))
		.collect();
	let theirs = floats(&ffmpeg(
		&["-f", "loas", "-i", "-", "-c:a", "pcm_f32le", "-f", "f32le"],
		bytes,
	));
	let ours = stream.decode();
	assert_eq!(ours.len(), theirs.len(), "{name}");
	let (mut sum, mut peak) = (0.0, 0.0f64);
	// Beyond full scale, the accuracy is relative to the loudest sample.
	let scale = ours.iter().fold(1.0f32, |most, it| most.max(it.abs()));
	for (a, b) in ours.iter().zip(&theirs) {
		let error = f64::from((a - b) / scale).abs();
		sum += error * error;
		peak = peak.max(error);
	}
	let rms = (sum / ours.len() as f64).sqrt();
	assert!(
		rms < 1.0 / 32768.0 / 12f64.sqrt() && peak < 1.0 / 16384.0,
		"{name}: RMS {rms:.2e}, peak {peak:.2e}"
	);
}

#[test]
#[ignore = "requires FFmpeg 9.0, run vectors.sh"]
fn ffmpeg_reads_every_layout_and_rate() {
	for layout in LAYOUTS {
		let channels = layout.channels();
		for rate in RATES {
			let mut pcm = tones(rate, layout, 24);
			// Attacks bring in the short windows, and each channel has its own part of them.
			let clicks = clicks(rate, 1024 * 24);
			for (i, it) in pcm.iter_mut().enumerate() {
				*it += clicks[i / channels] * 0.2 * (i % channels) as f32;
			}
			let mut stream = Stream::new(rate, layout, 2 * rate * full(layout) as u32);
			for (i, frame) in pcm.chunks(1024 * channels).enumerate() {
				let (least, most) = Encoder::bitrates(SampleRate::try_from(rate).unwrap(), layout).into_inner();
				let bitrate = [2 * rate * channels as u32, most, rate * channels as u32 / 2, least][i / 6];
				stream.encoder.set_bitrate(bitrate.min(most)).unwrap();
				stream.push(frame);
			}
			compare_decoders(&stream, &format!("{layout:?} at {rate} Hz"));
		}
	}
}

/// FFmpeg adds up the same scalefactors where they differ by as much as one step can say.
#[test]
#[ignore = "requires FFmpeg 9.0, run vectors.sh"]
fn ffmpeg_reads_bands_that_are_far_apart() {
	let layout = ChannelLayout::Mono;
	for rate in RATES {
		let (_, most) = Encoder::bitrates(SampleRate::try_from(rate).unwrap(), layout).into_inner();
		let mut stream = Stream::new(rate, layout, most);
		stream.all(&loud::after_quiet());
		compare_decoders(&stream, &format!("{rate} Hz"));
	}
}

#[test]
#[ignore = "requires FFmpeg 9.0, run vectors.sh"]
fn ffmpeg_reads_the_fixtures_and_codes_them_no_better() {
	for it in fixtures() {
		let name = format!("{} {} {:?}", it.name, it.rate, it.layout);
		let channels = it.layout.channels();
		let (rate, count, bitrate) = (it.rate.to_string(), channels.to_string(), it.bitrate.to_string());
		let bytes = it.pcm.iter().flat_map(|it| it.to_le_bytes()).collect();
		let input = ["-f", "f32le", "-ar", &rate, "-ac", &count, "-i", "-"];
		let coded = ffmpeg(
			&[&input[..], &["-c:a", "aac", "-b:a", &bitrate, "-f", "adts"]].concat(),
			bytes,
		);
		let size = coded.len();
		let decoded = floats(&ffmpeg(
			&["-f", "aac", "-i", "-", "-c:a", "pcm_f32le", "-f", "f32le"],
			coded,
		));
		let decoded = &decoded[1024 * channels..][..it.pcm.len()];

		// Where FFmpeg took less than it was given, we get no more than that.
		let frames = it.pcm.len() / channels / 1024 + 1;
		let taken = (8 * size * it.rate as usize / (1024 * frames)) as u32;
		let mut stream = Stream::new(it.rate, it.layout, it.bitrate.min(taken));
		stream.all(&it.pcm);
		compare_decoders(&stream, &name);
		let ours = quality(&it.pcm, &stream.decode()[1024 * channels..], channels, it.rate);
		let theirs = quality(&it.pcm, decoded, channels, it.rate);
		let spent: usize = stream.units.iter().map(Vec::len).sum();
		println!("{name}\n  ours   {spent:6} bytes {ours:.2?}\n  FFmpeg {size:6} bytes {theirs:.2?}");
		assert!(spent <= size);
		// FFmpeg can take over twice the bitrate, and then proves nothing.
		assert!(ours.snr > theirs.snr || size > 2 * spent, "{name}");
	}
}

/// The first 0.4 seconds of "one small step", of which the first frames are almost silent, with little
/// time to make up for what the start of the speech doesn't get.
#[test]
fn speech_right_after_the_start() {
	let mut adts = &include_bytes!("../data/speech.aac")[..];
	let mut decoder = AdtsDecoder::new(AdtsConfig::parse(adts).unwrap());
	let mut pcm = Vec::new();
	while !adts.is_empty() {
		let (unit, rest) = adts.split_at(usize::from(parse_adts(adts).unwrap().frame_bytes));
		let mut frame = [0.0; 1024];
		assert_eq!(decoder.decode_interleaved(unit, &mut frame), Ok(1024));
		pcm.extend(frame);
		adts = rest;
	}
	// About 1 dB below what each reached when they were set.
	for (bitrate, whole, first) in [
		(32_000, 20.3, 18.9),
		(48_000, 25.6, 22.4),
		(64_000, 31.8, 27.4),
		(96_000, 40.2, 35.8),
	] {
		let mut stream = Stream::new(44100, ChannelLayout::Mono, bitrate);
		stream.all(&pcm);
		let decoded = &stream.decode()[1024..];
		let all = snr(&pcm, decoded);
		// The five frames from the first loud one on.
		let start = snr(&pcm[1024..6 * 1024], &decoded[1024..6 * 1024]);
		assert!(
			all > whole && start > first,
			"{bitrate}: {all:.2} dB, {start:.2} dB at the start"
		);
	}
}
