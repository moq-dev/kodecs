//! Shared decode work for native and WebAssembly benchmarks.
use kodecs_aac::{AdtsConfig, AdtsDecoder, parse_adts};

const ADTS: &[u8] = include_bytes!("../../kodecs-aac/tests/data/tones.aac");

pub struct Decode {
	decoder: AdtsDecoder,
	samples: [f32; 2048],
	planar: bool,
}

pub fn setup(planar: bool) -> Decode {
	Decode {
		decoder: AdtsDecoder::new(AdtsConfig::parse(ADTS).unwrap()),
		samples: [0.0; 2048],
		planar,
	}
}

pub fn run(input: &mut Decode) -> f32 {
	let mut data = ADTS;
	while !data.is_empty() {
		let frame = usize::from(parse_adts(data).unwrap().frame_bytes);
		let (packet, rest) = data.split_at(frame);
		if input.planar {
			let (l, r) = input.samples.split_at_mut(1024);
			input.decoder.decode_planar(packet, &mut [l, r]).unwrap();
		} else {
			input.decoder.decode_interleaved(packet, &mut input.samples).unwrap();
		}
		data = rest;
	}
	input.samples[0]
}
