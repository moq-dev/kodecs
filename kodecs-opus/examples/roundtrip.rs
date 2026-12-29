//! Send 40 ms stereo packets, losing two in a row, then trim the codec delay.
use kodecs_opus::{Application, Channels, Decoder, Encoder, Error, Mapping, SampleRate, packet};

fn main() -> Result<(), Error> {
	const RATE: SampleRate = SampleRate::Hz48000;
	const CHANNELS: usize = 2;
	const SAMPLES: usize = RATE.hz() as usize * 40 / 1000;
	let mut encoder = Encoder::new(RATE, Channels::Stereo, Application::Audio)?;
	encoder.set_dtx(true);
	let mut decoder = Decoder::new(RATE, &Mapping::stereo())?;

	// A stereo ramp followed by silence long enough for discontinuous transmission.
	let mut input = vec![0i16; 20 * SAMPLES * CHANNELS];
	for (i, pair) in input[..6 * SAMPLES * CHANNELS]
		.as_chunks_mut::<CHANNELS>()
		.0
		.iter_mut()
		.enumerate()
	{
		let sample = (i % 200) as i16 * 100 - 10_000;
		pair.copy_from_slice(&[sample, -sample]);
	}
	let original_len = input.len();
	let delay = encoder.lookahead() * CHANNELS;
	// Pad to a complete packet so the end survives trimming the initial delay.
	input.resize((original_len + delay).next_multiple_of(SAMPLES * CHANNELS), 0);

	let mut bytes = [0; 1276 * 6];
	let mut pcm = [0; 5760 * CHANNELS]; // Up to 120 ms at 48 kHz.
	let mut decoded = Vec::new();
	let mut saw_dtx = false;
	let mut saw_multiple_frames = false;
	for (index, source) in input.as_chunks::<{ SAMPLES * CHANNELS }>().0.iter().enumerate() {
		let len = encoder.encode(source, &mut bytes)?;
		saw_dtx |= encoder.in_dtx();
		let n = if (2..4).contains(&index) {
			// We know the missing duration from the sender's fixed packet cadence.
			decoder.conceal(&mut pcm[..SAMPLES * CHANNELS])?
		} else {
			let packet = &bytes[..len];
			let frames = packet::frame_sizes(packet)?.len();
			saw_multiple_frames |= frames > 1;
			let per_frame = packet::samples_per_frame(packet, RATE).ok_or(Error::InvalidPacket)?;
			let n = decoder.decode(packet, &mut pcm)?;
			assert_eq!(n, per_frame * frames);
			assert_eq!(decoder.final_range(), encoder.final_range());
			n
		};
		assert_eq!(n, SAMPLES);
		decoded.extend_from_slice(&pcm[..n * CHANNELS]);
	}
	assert!(saw_dtx && saw_multiple_frames);
	let aligned = &decoded[delay..delay + original_len];
	assert!(aligned.iter().any(|&sample| sample != 0));
	println!(
		"{} samples per channel after trimming lookahead",
		aligned.len() / CHANNELS
	);
	Ok(())
}

#[test]
fn roundtrip() -> Result<(), Error> {
	main()
}
