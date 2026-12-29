//! The benchmarks' opurs decodes and encodes what kodecs-opus does, so their times compare.

#[path = "../benches/support/opurs.rs"]
mod opurs;

use kodecs_opus_harness::stream::{SPECS, Spec};
use kodecs_opus_harness::{Diff, Implementation, Pattern, decode};
use opurs::Kernels;

fn specs(names: &'static [&str]) -> impl Iterator<Item = &'static Spec> {
	SPECS.iter().filter(|spec| names.contains(&spec.name))
}

/// Within float rounding of kodecs-opus, before and after a reset.
#[test]
fn decodes_alike() {
	for spec in specs(&["silk-wb", "hybrid-fb", "celt-fb-stereo", "surround-5.1"]) {
		let stream = spec.reference();
		let config = stream.decoder(0);
		let run = |decoder: &mut dyn kodecs_opus_harness::Decode| {
			decode(decoder, &config, &stream.packets, Pattern::Clean).unwrap()
		};
		let expected = run(&mut *Implementation::KodecsOpus.decoder(&config).unwrap());
		let [simd, scalar] = [Kernels::Simd, Kernels::Scalar].map(|kernels| {
			let mut decoder = kernels.decoder(&config).unwrap();
			let out = run(&mut *decoder);
			let diff = Diff::new(&expected, &out);
			assert!(diff.snr > 120.0, "{spec} {kernels:?}: {diff}");
			decoder.reset().unwrap();
			assert!(Diff::new(&out, &run(&mut *decoder)).exact(), "{spec} {kernels:?} reset");
			out
		});
		// CELT's SIMD kernels round differently, so equal output would mean the cap did nothing.
		if cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) && spec.name.starts_with("celt") {
			assert!(!Diff::new(&simd, &scalar).exact(), "{spec}: both ran the same kernels");
		}
	}
}

/// The packets scalar C codes, where opurs's later libopus changed nothing, and as many bytes
/// within 1% elsewhere: any setting out of step would show.
#[test]
fn encodes_alike() {
	for spec in specs(&["silk-wb", "hybrid-fb", "celt-fb-stereo", "celt-auto"]) {
		let expected = &spec.reference().packets;
		let pcm = spec.pcm();
		for kernels in [Kernels::Simd, Kernels::Scalar] {
			let mut encoder = kernels.encoder(&spec.encoder).unwrap();
			let mut packet = vec![0; 1275 * 6];
			let packets: Vec<_> = pcm
				.chunks_exact(spec.frame * usize::from(spec.encoder.channels))
				.map(|frame| {
					let len = encoder.encode(frame, &mut packet).unwrap();
					packet[..len].to_vec()
				})
				.collect();
			if kernels == Kernels::Scalar && spec.name.starts_with("celt") {
				assert!(packets == *expected, "{spec} {kernels:?}: packets differ");
			}
			let [bytes, reference] = [&packets, expected].map(|packets| packets.iter().map(Vec::len).sum::<usize>());
			assert!(
				bytes.abs_diff(reference) * 100 < reference,
				"{spec} {kernels:?}: {bytes} bytes, not {reference}"
			);
		}
	}
}
