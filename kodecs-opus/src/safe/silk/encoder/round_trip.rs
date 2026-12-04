//! End-to-end checks: SILK packets the encoder writes decode cleanly through
//! [`crate::Decoder`].

use super::{range, Control, Encoder, Prefill};
use crate::{Decoder, Mapping};

/// A deterministic speech-like test signal at `rate`: voiced stretches (a gliding pulse train
/// through three formant resonators), an unvoiced stretch (noise through the same), and near
/// silence, cycling every second. A second channel is a delayed, quieter copy plus noise.
pub(super) fn speech(rate: i32, channels: usize, ms: usize, seed: u32) -> Vec<f32> {
	let n = rate as usize * ms / 1000;
	let mut state = seed;
	let mut noise = move || {
		state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
		f64::from(state >> 8) / f64::from(1u32 << 24) * 2.0 - 1.0
	};
	let nyquist = f64::from(rate) / 2.0;
	let resonators: Vec<(f64, f64)> = [(700.0, 0.97), (1200.0, 0.96), (2600.0, 0.94)]
		.into_iter()
		.filter(|&(hz, _)| hz < nyquist * 0.9)
		.map(|(hz, r)| (2.0 * r * (std::f64::consts::TAU * hz / f64::from(rate)).cos(), r * r))
		.collect();
	let mut history = vec![[0.0f64; 2]; resonators.len()];
	let mut phase = 0.0;
	let mut mono = Vec::with_capacity(n);
	for i in 0..n {
		let t = i as f64 / f64::from(rate);
		let excitation = match (t * 5.0) as usize % 5 {
			0..=2 => {
				let f0 = 120.0 + 40.0 * (std::f64::consts::TAU * 1.3 * t).sin();
				phase += f0 / f64::from(rate);
				if phase >= 1.0 {
					phase -= 1.0;
					1.0
				} else {
					0.0
				}
			}
			3 => 0.15 * noise(),
			_ => 0.0005 * noise(),
		};
		let mut x = excitation;
		for (&(a1, a2), h) in resonators.iter().zip(&mut history) {
			let y = x + a1 * h[0] - a2 * h[1];
			*h = [y, h[0]];
			x = y * (1.0 - a2);
		}
		mono.push(x);
	}
	let peak = mono.iter().fold(0.0f64, |m, &x| m.max(x.abs()));
	let scale = 0.5 / peak;
	let mut out = Vec::with_capacity(n * channels);
	for i in 0..n {
		out.push((mono[i] * scale) as f32);
		if channels == 2 {
			let delayed = if i >= 3 { mono[i - 3] } else { 0.0 };
			out.push((0.6 * delayed * scale + 0.01 * noise()) as f32);
		}
	}
	out
}

/// A control for SILK-only coding at a fixed internal rate.
pub(super) fn control(api_rate: i32, channels: usize, internal_rate: i32, payload_ms: i32, bit_rate: i32) -> Control {
	Control {
		api_channels: channels,
		internal_channels: channels,
		api_sample_rate: api_rate,
		max_internal_sample_rate: internal_rate,
		min_internal_sample_rate: 8000,
		desired_internal_sample_rate: internal_rate,
		payload_size_ms: payload_ms,
		bit_rate,
		complexity: 10,
		max_bits: 1274 * 8,
		..Control::default()
	}
}

/// One encoded packet: SILK's payload size (0 in DTX) and the range coder's bytes.
pub(super) struct Packet {
	pub internal_rate: i32,
	pub payload: Vec<u8>,
}

/// Encode `input` packet by packet, as the Opus layer would for SILK-only frames, with
/// `activity` giving each packet's Opus voice activity.
pub(super) fn encode(
	control: &mut Control,
	input: &[f32],
	prefill: Prefill,
	activity: impl Fn(usize) -> bool,
) -> Vec<Packet> {
	let channels = control.api_channels;
	let mut encoder = Encoder::new(channels);
	let mut pos = 0;
	if prefill != Prefill::None {
		let n = control.api_sample_rate as usize / 100 * channels;
		encoder
			.encode(control, &input[..n], None, prefill, true)
			.expect("prefill");
		pos = n;
	}
	let frame = (control.api_sample_rate * control.payload_size_ms / 1000) as usize * channels;
	let mut packets = Vec::new();
	while pos + frame <= input.len() {
		let mut buf = [0u8; 1275];
		let mut range = range::Encoder::new(&mut buf);
		let bytes = encoder
			.encode(
				control,
				&input[pos..pos + frame],
				Some(&mut range),
				Prefill::None,
				activity(packets.len()),
			)
			.expect("encode");
		let len = (range.tell() as usize).div_ceil(8);
		let out = range.finish().expect("the packet fits");
		packets.push(Packet {
			internal_rate: control.internal_sample_rate,
			payload: if bytes > 0 { out[..len].to_vec() } else { Vec::new() },
		});
		pos += frame;
	}
	packets
}

/// The TOC byte of a one-frame SILK-only Opus packet.
fn toc(internal_rate: i32, payload_ms: i32, stereo: bool) -> u8 {
	let bandwidth = match internal_rate {
		8000 => 0,
		12000 => 1,
		_ => 2,
	};
	let duration = match payload_ms {
		10 => 0,
		20 => 1,
		40 => 2,
		_ => 3,
	};
	((bandwidth * 4 + duration) << 3) | (u8::from(stereo) << 2)
}

/// The signal-to-noise ratio of `decoded` against `reference` (one channel each), in dB,
/// at the delay that maximizes it.
fn snr_db(reference: &[f32], decoded: &[f32], max_delay: usize) -> (f64, usize) {
	let mut best = (f64::NEG_INFINITY, 0);
	for delay in 0..max_delay {
		let pairs = reference.iter().zip(&decoded[delay..]);
		let (signal, noise) = pairs.fold((0.0f64, 0.0f64), |(s, n), (&r, &d)| {
			let r = f64::from(r);
			(s + r * r, n + (r - f64::from(d)).powi(2))
		});
		let snr = 10.0 * (signal / noise.max(1e-20)).log10();
		if snr > best.0 {
			best = (snr, delay);
		}
	}
	best
}

/// Encode and decode `input`, returning each channel's SNR and the bits per second used.
fn round_trip(mut control: Control, input: &[f32]) -> (Vec<f64>, f64) {
	let channels = control.api_channels;
	let payload_ms = control.payload_size_ms;
	let packets = encode(&mut control, input, Prefill::None, |_| true);
	let rate = control.api_sample_rate;
	let mut decoder = Decoder::new(rate as u32, &Mapping::family0(channels as u8).unwrap()).unwrap();
	let frame = (rate * payload_ms / 1000) as usize;
	let mut decoded = vec![0.0f32; packets.len() * frame * channels];
	let mut bits = 0;
	for (packet, out) in packets.iter().zip(decoded.chunks_mut(frame * channels)) {
		assert!(!packet.payload.is_empty(), "no DTX without use_dtx");
		let mut data = vec![toc(packet.internal_rate, payload_ms, channels == 2)];
		data.extend_from_slice(&packet.payload);
		bits += 8 * data.len();
		let samples = decoder.decode_float(&data, out).expect("the packet decodes");
		assert_eq!(samples, frame, "the decoder returns the packet's duration");
	}
	let seconds = (packets.len() * payload_ms as usize) as f64 / 1000.0;
	// Skip the first 100 ms while the encoder converges.
	let skip = rate as usize / 10;
	let snrs = (0..channels)
		.map(|c| {
			let take = |x: &[f32]| x.iter().skip(c).step_by(channels).copied().collect::<Vec<_>>();
			let reference = take(input);
			let decoded = take(&decoded);
			snr_db(
				&reference[skip..reference.len() - frame],
				&decoded[skip..],
				rate as usize / 100,
			)
			.0
		})
		.collect();
	(snrs, bits as f64 / seconds)
}

#[test]
fn single_frame_packets_round_trip_at_every_duration_and_bandwidth() {
	for (internal, bit_rate) in [(8000, 12000), (12000, 18000), (16000, 28000)] {
		for payload_ms in [10, 20, 40, 60] {
			for channels in [1, 2] {
				let input = speech(48000, channels, 2000, 7);
				let control = control(48000, channels, internal, payload_ms, bit_rate * channels as i32);
				let (snrs, bps) = round_trip(control, &input);
				let case = format!("{internal} Hz, {payload_ms} ms, {channels} ch: {snrs:?} dB at {bps:.0} b/s");
				// Within the target, allowing the TOC byte and the packet's rounding.
				let overhead = 8.0 * 1000.0 / payload_ms as f64 * 2.0;
				assert!(bps <= f64::from(bit_rate) * channels as f64 + overhead, "{case}");
				assert!(snrs.iter().all(|&snr| snr > 6.0), "{case}");
			}
		}
	}
}

#[test]
fn dtx_stops_sending_silence_and_resumes_with_speech() {
	for channels in [1, 2] {
		// 800 ms of active speech, 2 s of digital silence, then speech again.
		let speech_part = speech(16000, channels, 800, 3);
		let mut input = speech_part.clone();
		input.resize(input.len() + 2 * 16000 * channels, 0.0);
		input.extend_from_slice(&speech_part);

		let mut control = control(16000, channels, 16000, 20, 24000 * channels as i32);
		control.use_dtx = true;
		let channels_u8 = u8::try_from(channels).unwrap();
		let mut encoder = Encoder::new(channels);
		let mut decoder = Decoder::new(16000, &Mapping::family0(channels_u8).unwrap()).unwrap();
		let frame = 320 * channels;
		let mut sent = Vec::new();
		let mut in_dtx = Vec::new();
		for chunk in input.chunks_exact(frame) {
			let mut buf = [0u8; 1275];
			let mut range = range::Encoder::new(&mut buf);
			let bytes = encoder
				.encode(&mut control, chunk, Some(&mut range), Prefill::None, true)
				.unwrap();
			let len = (range.tell() as usize).div_ceil(8);
			let out = range.finish().unwrap();
			let mut pcm = vec![0.0f32; frame];
			let decoded = if bytes > 0 {
				let mut data = vec![toc(control.internal_sample_rate, 20, channels == 2)];
				data.extend_from_slice(&out[..len]);
				decoder.decode_float(&data, &mut pcm).unwrap()
			} else {
				// The receiver conceals a frame the sender left out.
				decoder.decode_float(&[], &mut pcm).unwrap()
			};
			assert_eq!(decoded, 320);
			sent.push(bytes > 0);
			in_dtx.push(encoder.in_dtx());
		}

		let speech_frames = 40;
		assert!(
			sent[..speech_frames].iter().all(|&s| s),
			"{channels} ch: speech is always sent"
		);
		let silence = &sent[speech_frames..speech_frames + 100];
		// Ten inactive frames go out before DTX, counting the speech's quiet tail.
		let first_skip = silence.iter().position(|&s| !s).expect("silence enters DTX");
		assert!(
			(5..=20).contains(&first_skip),
			"{channels} ch: DTX after {first_skip} frames"
		);
		// While in DTX, one frame in every 21 still goes out to keep the decoder's noise fresh.
		let refreshes: Vec<usize> = (first_skip..100).filter(|&i| silence[i]).collect();
		assert!(!refreshes.is_empty(), "{channels} ch: DTX refreshes the comfort noise");
		for pair in refreshes.windows(2) {
			assert_eq!(pair[1] - pair[0], 21, "{channels} ch: refresh spacing");
		}
		assert!(
			(speech_frames + first_skip..speech_frames + 100).all(|i| in_dtx[i]),
			"{channels} ch: in_dtx holds through the silence"
		);
		// Speech resumes within a frame of returning.
		assert!(
			sent[speech_frames + 101..].iter().all(|&s| s),
			"{channels} ch: speech is sent again"
		);
		assert!(!in_dtx[speech_frames + 101], "{channels} ch: DTX ends with speech");
	}
}
