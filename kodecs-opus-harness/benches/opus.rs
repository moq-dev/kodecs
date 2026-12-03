//! What each Opus implementation costs to decode and encode moq-audio's streams.
//!
//! Each case is `<implementation>/<stream>`, and one call codes the whole stream, so each item
//! is a millisecond of audio. `swole sim` counts instructions, which compare across
//! implementations on one host; C libopus here has no SIMD, like kodecs-opus. `kodecs-opus-safe`
//! is the staged safe port of libopus 1.6.1, so compare it with `libopus-1.6.1`; it decodes only
//! the CELT-only and SILK-only streams until its full decoder lands.
//!
//! Run with `cargo bench -p kodecs-opus-harness --bench opus` after `just fetch`.

use std::fmt;

use kodecs_opus::Error;
use kodecs_opus::unstable::{SilkOnlyDecoder, celt};
use kodecs_opus_harness::stream::{Mode, SPECS, Spec};
use kodecs_opus_harness::{Decode, Encode, Implementation, MAX_FRAME};
use swole::bench;

/// A coder under benchmark: a harness implementation, or the staged safe decoder.
#[derive(Clone, Copy)]
enum Coder {
	Implementation(Implementation),
	Safe,
}

impl fmt::Display for Coder {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		match self {
			Self::Implementation(implementation) => implementation.fmt(f),
			Self::Safe => f.write_str("kodecs-opus-safe"),
		}
	}
}

#[derive(Clone, Copy)]
struct Case {
	coder: Coder,
	spec: &'static Spec,
}

impl fmt::Display for Case {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		write!(f, "{}/{}", self.coder, self.spec)
	}
}

impl Case {
	fn millis(self) -> usize {
		self.spec.seconds * 1000
	}

	fn implementation(self) -> Implementation {
		match self.coder {
			Coder::Implementation(implementation) => implementation,
			Coder::Safe => unreachable!("the safe port only decodes"),
		}
	}
}

/// Each implementation on each of `streams`, skipping what it cannot code.
fn cases(streams: &[&str], encode: bool) -> Vec<Case> {
	let mut cases = Vec::new();
	for spec in SPECS.iter().filter(|spec| streams.contains(&spec.name)) {
		for implementation in Implementation::ALL {
			// Only C libopus encodes surround.
			if encode && spec.encoder.channels > 2 && !matches!(implementation, Implementation::Libopus(_)) {
				continue;
			}
			cases.push(Case {
				coder: Coder::Implementation(implementation),
				spec,
			});
		}
		if !encode && spec.encoder.channels <= 2 && matches!(spec.mode, Mode::Celt | Mode::Silk) {
			cases.push(Case {
				coder: Coder::Safe,
				spec,
			});
		}
	}
	cases
}

fn decode_cases() -> Vec<Case> {
	cases(
		&[
			"silk-wb",
			"silk-wb-stereo",
			"hybrid-fb",
			"celt-fb",
			"celt-fb-stereo",
			"surround-5.1",
		],
		false,
	)
}

fn encode_cases() -> Vec<Case> {
	cases(&["silk-wb", "hybrid-fb", "celt-fb-stereo"], true)
}

/// The safe CELT-only decoder.
struct SafeCelt(celt::Decoder);

impl Decode for SafeCelt {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.0.decode_float(packet, pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		self.0.reset();
		Ok(())
	}
}

/// The safe SILK-only decoder, which resets by returning to a fresh copy.
struct SafeSilk {
	decoder: SilkOnlyDecoder,
	fresh: SilkOnlyDecoder,
}

impl Decode for SafeSilk {
	fn decode(&mut self, packet: &[u8], pcm: &mut [f32]) -> Result<usize, Error> {
		self.decoder.decode_float(packet, pcm)
	}

	fn reset(&mut self) -> Result<(), Error> {
		self.decoder.clone_from(&self.fresh);
		Ok(())
	}
}

struct Decoding {
	decoder: Box<dyn Decode>,
	packets: Vec<Vec<u8>>,
	pcm: Vec<f32>,
}

fn decoding(case: Case) -> Decoding {
	let stream = case.spec.reference();
	let config = stream.decoder(0);
	let channels = config.mapping.table.len();
	let decoder: Box<dyn Decode> = match (case.coder, case.spec.mode) {
		(Coder::Implementation(implementation), _) => implementation.decoder(&config).unwrap(),
		(Coder::Safe, Mode::Celt) => Box::new(SafeCelt(celt::Decoder::new(config.sample_rate, channels).unwrap())),
		(Coder::Safe, Mode::Silk) => {
			let fresh = SilkOnlyDecoder::new(config.sample_rate, channels.try_into().unwrap()).unwrap();
			Box::new(SafeSilk {
				decoder: fresh.clone(),
				fresh,
			})
		}
		(Coder::Safe, Mode::Hybrid) => unreachable!("the safe port decodes no hybrid stream yet"),
	};
	Decoding {
		decoder,
		pcm: vec![0.0; MAX_FRAME * channels],
		packets: stream.packets.clone(),
	}
}

fn reset_decoder(input: &mut Decoding) {
	input.decoder.reset().unwrap();
}

#[bench(args = decode_cases(), setup = decoding, before = reset_decoder, items = Case::millis)]
fn decode(input: &mut Decoding) -> usize {
	let mut samples = 0;
	for packet in &input.packets {
		samples += input.decoder.decode(packet, &mut input.pcm).unwrap();
	}
	samples
}

struct Encoding {
	encoder: Box<dyn Encode>,
	pcm: Vec<f32>,
	frame: usize,
	packet: Vec<u8>,
}

fn encoding(case: Case) -> Encoding {
	Encoding {
		encoder: case.implementation().encoder(&case.spec.encoder).unwrap(),
		pcm: case.spec.pcm(),
		frame: case.spec.frame * usize::from(case.spec.encoder.channels),
		packet: vec![0; 1275 * 6],
	}
}

fn reset_encoder(input: &mut Encoding) {
	input.encoder.reset().unwrap();
}

#[bench(args = encode_cases(), setup = encoding, before = reset_encoder, items = Case::millis)]
fn encode(input: &mut Encoding) -> usize {
	let mut bytes = 0;
	for frame in input.pcm.chunks_exact(input.frame) {
		bytes += input.encoder.encode(frame, &mut input.packet).unwrap();
	}
	bytes
}

fn main() {
	// `cargo test --all-targets` runs this target too, with neither `--bench` (which `cargo
	// bench` passes) nor the variables `swole` sets; coding every stream there would only
	// repeat the tests, slowly.
	let runner = ["SWOLE_LIST", "SWOLE_BENCH"]
		.iter()
		.any(|var| std::env::var_os(var).is_some());
	if runner || std::env::args().any(|arg| arg == "--bench") {
		swole::main();
	}
}
