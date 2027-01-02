//! Shared encode work for native and WebAssembly benchmarks.
use crate::fixtures::{clicks, music, speech, stereo};
use kodecs_aac::{ChannelLayout, Encoder, SampleRate};

const RATE: u32 = 48000;
const FRAMES: usize = 48;

pub struct Encode {
	encoder: Encoder,
	samples: Vec<f32>,
	unit: Vec<u8>,
}

/// About a second, which brings in chords, vowels, hiss, and attacks with short windows.
pub fn setup(channels: usize) -> Encode {
	let layout = ChannelLayout::try_from(channels).unwrap();
	let length = 1024 * FRAMES;
	let (music, speech, clicks) = (music(RATE, length), speech(RATE, length), clicks(RATE, length));
	let samples = match layout {
		ChannelLayout::Mono => speech,
		ChannelLayout::Stereo => stereo(&music, &speech),
		_ => {
			let parts = [&music, &speech, &clicks];
			(0..length * channels)
				.map(|i| parts[i % channels % 3][i / channels])
				.collect()
		}
	};
	let encoder = Encoder::new(SampleRate::try_from(RATE).unwrap(), layout, 64_000 * channels as u32).unwrap();
	let unit = vec![0; encoder.max_packet_len()];
	Encode { encoder, samples, unit }
}

pub fn run(input: &mut Encode) -> usize {
	let size = 1024 * input.encoder.layout().channels();
	let mut bytes = 0;
	for frame in input.samples.chunks_exact(size) {
		bytes += input.encoder.encode_interleaved(frame, &mut input.unit).unwrap();
	}
	bytes
}
