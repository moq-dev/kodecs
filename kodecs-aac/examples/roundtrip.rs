//! Encode a 440 Hz tone, transmit its AudioSpecificConfig once, then decode each raw packet.
#![forbid(unsafe_code)]

use kodecs_aac::{ChannelLayout, Decoder, Encoder, SampleRate, parse_config};
use std::f32::consts::TAU;

fn main() -> Result<(), Box<dyn std::error::Error>> {
	let mut encoder = Encoder::new(SampleRate::Hz48000, ChannelLayout::Mono, 64_000)?;
	let asc = encoder.config();
	let config = parse_config(&asc)?;
	let mut decoder = Decoder::new(&asc)?;
	assert_eq!(decoder.config(), config);

	let mut packet = vec![0; encoder.max_packet_len()];
	let mut pcm = vec![0.0; decoder.frame_len() * usize::from(config.channels)];
	let tone: [f32; Encoder::FRAME_LEN] =
		std::array::from_fn(|i| 0.5 * (TAU * 440.0 * i as f32 / config.rate as f32).sin());

	// The first decoded frame is priming. A final silent input frame brings out the tone.
	for frame in [&tone, &[0.0; Encoder::FRAME_LEN]] {
		let bytes = encoder.encode_interleaved(frame, &mut packet)?;
		let samples = decoder.decode_interleaved(&packet[..bytes], &mut pcm)?;
		assert_eq!(samples, Encoder::FRAME_LEN);
	}
	let peak = pcm.iter().copied().map(f32::abs).fold(0.0, f32::max);
	assert!(peak > 0.0);
	println!(
		"ASC {asc:02x?}, {} Hz, {} samples after priming, peak {peak:.3}",
		config.rate,
		pcm.len()
	);
	Ok(())
}
