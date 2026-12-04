use super::*;
use crate::safe::{Decoder, Mapping};

/// What a test signal sounds like.
#[derive(Clone, Copy, Debug)]
enum Kind {
	/// A sum of tones below 5 kHz, different in each channel.
	Tones,
	/// White noise through a one-pole low-pass at about 3 kHz.
	Noise,
}

/// Half a second of `kind` in `channels` interleaved channels at 48 kHz, at about -10 dBFS.
fn signal(kind: Kind, channels: usize) -> Vec<f32> {
	const LEN: usize = 24000;
	let mut pcm = vec![0.0f32; LEN * channels];
	let mut seed = 11u32;
	let mut lowpass = [0.0f32; 2];
	for i in 0..LEN {
		for c in 0..channels {
			let t = i as f32 / 48000.0;
			pcm[i * channels + c] = match kind {
				Kind::Tones => {
					let base = 220.0 * (c + 2) as f32;
					0.15 * (std::f32::consts::TAU * base * t).sin()
						+ 0.1 * (std::f32::consts::TAU * 3.0 * base * t).sin()
						+ 0.05 * (std::f32::consts::TAU * 4321.0 * t).sin()
				}
				Kind::Noise => {
					seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
					let white = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
					lowpass[c] = 0.67 * lowpass[c] + 0.33 * white;
					0.6 * lowpass[c]
				}
			};
		}
	}
	pcm
}

/// The signal-to-noise ratio of `decoded` against `original` in dB, at the delay that
/// maximizes it, skipping the first 50 ms while the codec settles.
fn snr(original: &[f32], decoded: &[f32], channels: usize) -> f64 {
	const SKIP: usize = 2400;
	let frames = original.len() / channels;
	(0..=480)
		.map(|delay| {
			let (mut signal, mut noise) = (0.0f64, 0.0f64);
			for i in SKIP..frames - delay {
				for c in 0..channels {
					let x = f64::from(original[i * channels + c]);
					let y = f64::from(decoded[(i + delay) * channels + c]);
					signal += x * x;
					noise += (x - y) * (x - y);
				}
			}
			10.0 * (signal / noise).log10()
		})
		.fold(f64::NEG_INFINITY, f64::max)
}

struct RoundTrip {
	snr: f64,
	/// Each frame's CELT bytes, without the TOC byte.
	sizes: Vec<usize>,
}

/// Encode `kind` in single-frame CELT packets of `frame` samples, decode them with the
/// public decoder, and measure the result.
fn round_trip(kind: Kind, channels: usize, frame: usize, bitrate: i32, vbr: bool) -> RoundTrip {
	let pcm = signal(kind, channels);
	let mut encoder = Encoder::new(SampleRate::Hz48000, channels).expect("valid encoder");
	encoder.set_bitrate(Bitrate::Bits(bitrate));
	encoder.set_vbr(vbr);
	encoder.set_complexity(10);
	let mapping = Mapping::family0(channels as u8).expect("valid mapping");
	let mut decoder = Decoder::new(48000, &mapping).expect("valid decoder");
	let lm = (0..=MAX_LM)
		.find(|&lm| SHORT_MDCT_SIZE << lm == frame)
		.expect("a CELT frame size");
	// Fullband CELT-only configurations 28 to 31, one frame.
	let toc = ((28 + lm as u8) << 3) | (u8::from(channels == 2) << 2);

	let mut decoded = vec![0.0f32; pcm.len()];
	let mut sizes = Vec::new();
	for (input, output) in pcm
		.chunks_exact(frame * channels)
		.zip(decoded.chunks_exact_mut(frame * channels))
	{
		let mut packet = [0u8; 1 + MAX_FRAME_BYTES];
		packet[0] = toc;
		let len = {
			let enc = range::Encoder::new(&mut packet[1..]);
			encoder.encode(input, frame, enc).expect("encodes").len()
		};
		sizes.push(len);
		let samples = decoder.decode_float(&packet[..1 + len], output).expect("decodes");
		assert_eq!(samples, frame, "decoded duration");
	}
	RoundTrip {
		snr: snr(&pcm, &decoded, channels),
		sizes,
	}
}

/// Every frame size, channel count, and signal round-trips at high quality, CBR frames fill
/// exactly their bitrate's bytes, and VBR frames average near it.
#[test]
fn frames_round_trip_through_the_decoder() {
	for channels in [1, 2] {
		for frame in [120, 240, 480, 960] {
			for kind in [Kind::Tones, Kind::Noise] {
				for vbr in [false, true] {
					let bitrate = 64000 * channels as i32;
					let result = round_trip(kind, channels, frame, bitrate, vbr);
					let label = format!("{kind:?}, {channels} channels, {frame} samples, vbr {vbr}");
					let bytes = (bitrate * frame as i32 / 48000 + 4) / 8;
					let mean = result.sizes.iter().sum::<usize>() as f64 / result.sizes.len() as f64;
					if vbr {
						assert!(
							(mean - bytes as f64).abs() < 0.25 * bytes as f64,
							"{label}: mean {mean} bytes for {bytes}"
						);
					} else {
						assert!(
							result.sizes.iter().all(|&size| size == bytes as usize),
							"{label}: {:?}",
							result.sizes
						);
					}
					// CELT codes noise perceptually, folding and filling rather than matching its
					// waveform.
					let min_snr = match kind {
						Kind::Tones => 20.0,
						Kind::Noise => 5.0,
					};
					assert!(result.snr > min_snr, "{label}: SNR {:.1} dB", result.snr);
				}
			}
		}
	}
}

/// Digital silence codes as the two-byte silence frame in VBR and decodes to silence.
#[test]
fn silence_codes_in_two_bytes() {
	let mut encoder = Encoder::new(SampleRate::Hz48000, 2).expect("valid encoder");
	encoder.set_bitrate(Bitrate::Bits(128000));
	encoder.set_vbr(true);
	let mut buf = [0u8; 1275];
	let pcm = [0.0f32; 2 * 960];
	for _ in 0..3 {
		let enc = range::Encoder::new(&mut buf);
		let packet = encoder.encode(&pcm, 960, enc).expect("encodes");
		assert_eq!(packet.len(), 2);
	}
}

/// A pulse train gets a prefilter at its period, or a multiple, with a strong gain.
#[test]
fn prefilter_locks_onto_a_pulse_train() {
	const PERIOD: usize = 240;
	let mut encoder = Encoder::new(SampleRate::Hz48000, 1).expect("valid encoder");
	encoder.set_complexity(10);
	let mut pcm = vec![0.0f32; 960 * 8];
	for (i, x) in pcm.iter_mut().enumerate() {
		let phase = i % PERIOD;
		*x = if phase < 4 { 0.5 } else { 0.0 } + 0.02 * (i as f32 * 0.37).sin();
	}
	for input in pcm.as_chunks::<960>().0 {
		let mut buf = [0u8; 160];
		let enc = range::Encoder::new(&mut buf);
		encoder.encode(input, 960, enc).expect("encodes");
	}
	let filter = encoder.prefilter;
	assert!(filter.gain > 0.3, "{filter:?}");
	assert_eq!(filter.period % PERIOD, 0, "{filter:?}");
}

/// Stereo input coded as one stream channel decodes to the same mono content in both.
#[test]
fn stereo_input_codes_as_a_mono_stream() {
	let pcm = signal(Kind::Tones, 2);
	let mut encoder = Encoder::new(SampleRate::Hz48000, 2).expect("valid encoder");
	encoder.set_stream_channels(1);
	let mapping = Mapping::family0(2).expect("valid mapping");
	let mut decoder = Decoder::new(48000, &mapping).expect("valid decoder");
	let mut output = [0.0f32; 2 * 960];
	for input in pcm.as_chunks::<{ 2 * 960 }>().0.iter().take(10) {
		let mut packet = [0u8; 161];
		packet[0] = 31 << 3;
		let enc = range::Encoder::new(&mut packet[1..]);
		let len = encoder.encode(input, 960, enc).expect("encodes").len();
		assert_eq!(
			decoder.decode_float(&packet[..1 + len], &mut output).expect("decodes"),
			960
		);
	}
	let energy: f32 = output.iter().map(|x| x * x).sum();
	assert!(energy > 1.0, "energy {energy}");
	for pair in output.as_chunks::<2>().0 {
		assert_eq!(pair[0], pair[1]);
	}
}

/// Input at lower rates upsamples, still filling the frame.
#[test]
fn lower_input_rates_upsample() {
	let mut encoder = Encoder::new(SampleRate::Hz16000, 1).expect("valid encoder");
	let pcm: Vec<f32> = (0..320).map(|i| 0.3 * (i as f32 * 0.2).sin()).collect();
	let mut buf = [0u8; 80];
	let enc = range::Encoder::new(&mut buf);
	assert_eq!(encoder.encode(&pcm, 320, enc).expect("encodes").len(), 80);
	let enc = range::Encoder::new(&mut buf);
	assert_eq!(encoder.encode(&pcm[..100], 100, enc), Err(Error::BadArg));
}

/// Narrow band ranges encode, even above the tonality analysis's leak bands, and reversed
/// ranges or impossible frame sizes are rejected.
#[test]
fn band_ranges_and_bad_arguments() {
	let pcm = signal(Kind::Noise, 1);
	let pcm = &pcm[..960];
	let mut buf = [0u8; 1275];
	for (start, end) in [(0, 3), (20, 21)] {
		let mut encoder = Encoder::new(SampleRate::Hz48000, 1).expect("valid encoder");
		encoder.set_start_band(start);
		encoder.set_end_band(end);
		encoder.set_analysis(Some(Analysis {
			tonality: 0.5,
			tonality_slope: 0.0,
			activity: 1.0,
			bandwidth: 20,
			max_pitch_ratio: 1.0,
			leak_boost: [64; LEAK_BANDS],
		}));
		let enc = range::Encoder::new(&mut buf);
		encoder.encode(pcm, 960, enc).expect("encodes");
	}

	let mut encoder = Encoder::new(SampleRate::Hz24000, 1).expect("valid encoder");
	let enc = range::Encoder::new(&mut buf);
	assert_eq!(encoder.encode(pcm, usize::MAX / 2 + 241, enc), Err(Error::BadArg));
	encoder.set_start_band(17);
	encoder.set_end_band(17);
	let enc = range::Encoder::new(&mut buf);
	assert_eq!(encoder.encode(pcm, 480, enc), Err(Error::BadArg));
}

/// At the same rate, quality stays within 3 dB of the c2rust libopus 1.3.1 encoder's CELT
/// mode, which adds its own tonality analysis.
#[test]
fn quality_matches_the_reference_encoder() {
	for channels in [1, 2] {
		for frame in [480, 960] {
			for kind in [Kind::Tones, Kind::Noise] {
				let bitrate = 64000 * channels as u32;
				let pcm = signal(kind, channels);
				let mut reference =
					crate::Encoder::new(48000, channels as u8, crate::Application::Audio).expect("valid encoder");
				reference.set_bitrate(bitrate).expect("valid bitrate");
				reference.set_signal(crate::Signal::Music).expect("valid signal");
				let mapping = Mapping::family0(channels as u8).expect("valid mapping");
				let mut decoder = Decoder::new(48000, &mapping).expect("valid decoder");
				let mut decoded = vec![0.0f32; pcm.len()];
				let mut bytes = 0;
				for (input, output) in pcm
					.chunks_exact(frame * channels)
					.zip(decoded.chunks_exact_mut(frame * channels))
				{
					let mut packet = [0u8; 1500];
					let len = reference.encode_float(input, &mut packet).expect("encodes");
					assert!(packet[0] >> 3 >= 16, "configuration {} isn't CELT-only", packet[0] >> 3);
					bytes += len - 1;
					decoder.decode_float(&packet[..len], output).expect("decodes");
				}
				let reference_snr = snr(&pcm, &decoded, channels);
				let reference_bytes = bytes as f64 / (pcm.len() / channels / frame) as f64;

				let ours = round_trip(kind, channels, frame, bitrate as i32, true);
				let our_bytes = ours.sizes.iter().sum::<usize>() as f64 / ours.sizes.len() as f64;
				let label = format!("{kind:?}, {channels} channels, {frame} samples");
				assert!(
					ours.snr > reference_snr - 3.0,
					"{label}: SNR {:.1} dB against {reference_snr:.1}",
					ours.snr
				);
				assert!(
					(our_bytes - reference_bytes).abs() < 0.05 * reference_bytes,
					"{label}: {our_bytes} bytes against {reference_bytes}"
				);
			}
		}
	}
}
