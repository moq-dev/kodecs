//! ISO/IEC 14496-26 LC streams and FFmpeg 9.0 differential tests.
#![forbid(unsafe_code)]

use kodecs_aac::internals::{Scratch, Shape, analyze, packet as spectra};
use kodecs_aac::{AdtsConfig, AdtsDecoder, Error, Layout, parse_adts};
use kodecs_aac_harness::{Cosines, SEQUENCES, synthesis, windows};
use std::{fs, path::Path};

#[derive(Default)]
struct Errors {
	sum: f64,
	largest: f64,
	count: usize,
}

impl Errors {
	fn add(&mut self, ours: f32, exact: f64) {
		let err = (f64::from(ours) - exact).abs();
		self.sum += err * err;
		self.largest = self.largest.max(err);
		self.count += 1;
	}

	fn check(&self, name: &str, reference: &str) {
		// ISO/IEC 14496-26 full accuracy, normalized to full scale 1.
		let rms = (self.sum / self.count as f64).sqrt();
		println!("{name} against {reference}, RMS {rms:.3e}, peak {:.3e}", self.largest);
		assert!(
			rms < 1.0 / 32768.0 / 12.0_f64.sqrt() && self.largest < 1.0 / 16384.0,
			"{name} {reference}"
		);
	}
}

/// The low bit of a window code.
fn shape(code: u8) -> Shape {
	if code & 1 == 0 { Shape::Sine } else { Shape::Kaiser }
}

/// Scalefactor bands at 44.1 kHz (ISO/IEC 14496-3:2009, 4.5.4), which each stream with noise uses.
const LONG: [usize; 50] = [
	0, 4, 8, 12, 16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80, 88, 96, 108, 120, 132, 144, 160, 176, 196, 216, 240,
	264, 292, 320, 352, 384, 416, 448, 480, 512, 544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 1024,
];
const SHORT: [usize; 15] = [0, 4, 8, 12, 16, 20, 28, 36, 44, 56, 68, 80, 96, 112, 128];

/// The window codes of a frame, and its lines with two seeds for the noise.
type Frame = (Vec<u8>, [Vec<f32>; 2]);

/// The standard leaves the noise sequence open, so noise cannot be compared
/// by sample, only by the energy of each band. The filterbank is orthogonal,
/// so its forward transform gives back the lines that a reference came from.
/// Lines that don't depend on the seed have no noise, and compare one by one.
fn compare_bands(frames: &[Frame], reference: &[f32], map: &[usize]) -> [Errors; 2] {
	let [mut coded, mut noise] = [Errors::default(), Errors::default()];
	let (mut scratch, mut lines) = (Scratch::new(), [0.0; 1024]);
	for (ch, &index) in map.iter().enumerate() {
		let pcm: Vec<_> = reference[index..].iter().step_by(map.len()).copied().collect();
		let mut before = Shape::Sine;
		// The last frame has no next one to give back its second half.
		for (t, pcm) in pcm.as_chunks::<1024>().0.windows(2).enumerate() {
			let (codes, ours) = &frames[t];
			let sequence = SEQUENCES[usize::from(codes[ch] >> 1)];
			let bands = if codes[ch] >> 1 == 2 { &SHORT[..] } else { &LONG };
			analyze(
				&pcm[0],
				&pcm[1],
				sequence,
				before,
				shape(codes[ch]),
				&mut lines,
				&mut scratch,
			)
			.unwrap();
			before = shape(codes[ch]);
			let [ours, other] = ours.each_ref().map(|it| &it[ch * 1024..][..1024]);
			for window in (0..1024).step_by(bands[bands.len() - 1]) {
				for band in bands.windows(2) {
					let band = window + band[0]..window + band[1];
					let (ours, other, theirs) = (&ours[band.clone()], &other[band.clone()], &lines[band]);
					if ours == other {
						for (&a, &b) in ours.iter().zip(theirs) {
							coded.add(a / 2048f32.sqrt(), f64::from(b) / 2048f64.sqrt());
						}
						continue;
					}
					// The RMS of the PCM that the band alone would make.
					let level = |lines: &[f32]| {
						let sum: f64 = lines.iter().map(|&x| f64::from(x).powi(2)).sum();
						(sum / lines.len() as f64 / 2048.0).sqrt()
					};
					noise.add(level(ours) as f32, level(theirs));
				}
			}
		}
	}
	[coded, noise]
}

fn compare(dir: &Path, name: &str) {
	let stream = fs::read(dir.join(format!("{name}.aac"))).unwrap();
	let reference: Vec<_> = fs::read(dir.join(format!("{name}.f32")))
		.unwrap()
		.as_chunks()
		.0
		.iter()
		.map(|&it| f32::from_le_bytes(it))
		.collect();
	let mut decoder = AdtsDecoder::new(AdtsConfig::parse(&stream).unwrap());
	let config = kodecs_aac::internals::adts_config(&stream).unwrap();
	// The internal spectra always use element order. These fixtures use the
	// following mappings from each core channel to the FFmpeg and ISO references.
	let map: &[usize] = match decoder.config().channels {
		1 => &[0],
		2 => &[0, 1],
		3 => &[2, 0, 1],
		6 => &[2, 0, 1, 4, 5, 3],
		8 => &[2, 0, 1, 6, 7, 4, 5, 3],
		_ => panic!("unexpected layout"),
	};
	// A program retains core order. Numbered layouts already match the references.
	let program = matches!(decoder.config().layout, Layout::Program(_));
	let s16: Option<Vec<_>> = name.starts_with("al").then(|| {
		let suffix = if name == "al06_44" { "_reorder" } else { "" };
		let bytes = fs::read(dir.join(format!("{name}{suffix}.s16"))).unwrap();
		let samples = bytes.as_chunks().0.iter();
		samples.map(|&it| f32::from(i16::from_le_bytes(it)) / 32768.0).collect()
	});
	let mut pcm = vec![0.0; 1024 * map.len()];
	let mut overlap = vec![Vec::new(); map.len()];
	let mut previous = vec![Shape::Sine; map.len()];
	let mut spectrum = vec![0.0; pcm.len()];
	let mut fills = vec![0; map.len()];
	let mut codes = vec![0u8; map.len()];
	let mut seed = 0x5a3c9e17; // The same as `SEED` in `kodecs-aac/src/decoder.rt`.
	// Noise makes up every line of the first, and some of the second. None of the others has any.
	let noise = ["al18_44", "speech"].contains(&name);
	let mut frames = Vec::new();
	let mut other = spectrum.clone();
	let mut mixed = false;
	let (mut pos, mut offset) = (0, 0);
	let (mut ffmpeg, mut exact, mut rounded) = (Errors::default(), Errors::default(), Errors::default());
	while pos < stream.len() {
		let h = parse_adts(&stream[pos..]).unwrap();
		let end = pos + usize::from(h.frame_bytes);
		let packet = &stream[pos..end];
		decoder
			.decode_interleaved(packet, &mut pcm)
			.unwrap_or_else(|e| panic!("{name} at byte {pos}, {e}"));
		spectra(packet, &mut fills, true, config, !seed, &mut codes, &mut other).unwrap();
		seed = spectra(packet, &mut fills, true, config, seed, &mut codes, &mut spectrum).unwrap();
		let same = spectrum.iter().zip(&other).filter(|(a, b)| a == b).count();
		match name {
			"al18_44" => assert_eq!(same, 0, "{name} at byte {pos}"),
			"speech" => mixed |= same > 0 && same < spectrum.len(),
			_ => assert_eq!(same, spectrum.len(), "{name} at byte {pos}"),
		}
		if noise {
			frames.push((codes.clone(), [spectrum.clone(), other.clone()]));
		}
		for (ch, &code) in codes.iter().enumerate() {
			let shape = shape(code);
			let window = windows(SEQUENCES[usize::from(code >> 1)], previous[ch], shape);
			let cosines = Cosines::new(window[0].1.len());
			let direct = synthesis(&spectrum[ch * 1024..][..1024], &window, &cosines, &mut overlap[ch]);
			previous[ch] = shape;
			let output = if program { ch } else { map[ch] };
			for (&sample, other) in pcm[output..].iter().step_by(map.len()).zip(direct) {
				exact.add(sample, other);
			}
		}
		for samples in pcm.chunks_exact(map.len()) {
			for (ch, &sample) in samples.iter().enumerate() {
				let index = offset + if program { map[ch] } else { ch };
				ffmpeg.add(sample, f64::from(reference[index]));
				if let Some(s16) = &s16 {
					rounded.add(sample, f64::from(s16[index]));
				}
			}
			offset += map.len();
		}
		pos = end;
	}
	assert_eq!(offset, reference.len(), "{name}");
	if noise {
		let [coded, energy] = compare_bands(&frames, &reference, map);
		assert_eq!((mixed, coded.count > 0), (name == "speech", name == "speech"));
		if mixed {
			coded.check(name, "FFmpeg, lines without noise");
		}
		ffmpeg = energy;
	}
	ffmpeg.check(name, if noise { "FFmpeg, bands of noise" } else { "FFmpeg" });
	exact.check(name, "direct f64 IMDCT");
	// Quantization of the 16-bit reference itself contributes RMS error.
	// Use the full-precision oracles above for RMS, also check the peak here.
	if let Some(s16) = s16 {
		assert_eq!(offset, s16.len());
		if noise {
			[_, rounded] = compare_bands(&frames, &s16, map);
		}
		println!("{name} against the 16-bit reference, peak {:.3e}", rounded.largest);
		assert!(rounded.largest < 1.0 / 16384.0, "{name} s16");
	}
}

#[test]
#[ignore = "requires the conformance inputs and FFmpeg 9.0, run vectors.sh"]
fn conformance() {
	let dir = std::env::var_os("AAC_VECTORS").expect("run vectors.sh");
	let dir = Path::new(&dir);
	let coupled = fs::read(dir.join("al07_96.aac")).unwrap();
	assert!(matches!(AdtsConfig::parse(&coupled), Err(Error::Unsupported)));
	for name in [
		"al04_44", "al05_44", "al06_44", "al17_44", "al18_44", "speech", "5.1", "7.1",
	] {
		compare(dir, name);
	}
}
