//! kodecs-opus decodes moq-audio's streams, clean, lost, and reset, bit for bit as C libopus
//! 1.6.1 does.

use kodecs_opus_harness::stream::{Mode, SPECS, Stream};
use kodecs_opus_harness::{Diff, Implementation, Pattern, Version, decode};

/// Each stream codes in the mode it is named for, its DTX packets are present, and frames
/// longer than one Opus frame holds pack several to a packet.
fn check_stream(stream: &Stream) {
	let spec = stream.spec;
	let coded = stream.packets.iter().filter(|packet| packet.len() > 2);
	let in_mode = coded
		.clone()
		.filter(|packet| Mode::of(packet) == Some(spec.mode))
		.count();
	assert!(
		in_mode * 10 >= coded.count() * 9,
		"{spec}: fewer than 90% of packets code as {:?}",
		spec.mode
	);
	let dtx = stream.packets.iter().filter(|packet| packet.len() <= 2).count();
	if spec.encoder.dtx {
		assert!(dtx >= 10, "{spec}: only {dtx} DTX packets");
	}
	let millis = spec.frame * 1000 / spec.encoder.sample_rate as usize;
	let longest = if spec.mode == Mode::Silk { 60 } else { 20 };
	if millis > longest {
		let single = stream.packets.iter().filter(|packet| packet[0] & 3 == 0).count();
		assert_eq!(single, 0, "{spec}: {single} packets hold one frame");
	}
}

#[test]
fn streams_match_libopus() {
	let mut failures = Vec::new();
	for spec in SPECS {
		let stream = spec.reference();
		check_stream(stream);
		let channels = stream.mapping.table.len();
		let runs = Pattern::ALL
			.map(|pattern| (pattern, 0))
			.into_iter()
			.chain([(Pattern::Clean, -300)]);
		for (pattern, gain) in runs {
			let config = stream.decoder(gain);
			let mut reference = Implementation::Libopus(Version::V1_6_1).decoder(&config).unwrap();
			let mut ours = Implementation::KodecsOpus.decoder(&config).unwrap();
			let expected = decode(reference.as_mut(), channels, &stream.packets, pattern).unwrap();
			let actual = decode(ours.as_mut(), channels, &stream.packets, pattern).unwrap();
			let diff = Diff::new(&expected, &actual);
			if !diff.exact() {
				failures.push(format!("{spec} {pattern} gain {gain}: {diff}"));
			}
		}
	}
	assert!(failures.is_empty(), "decodes differ:\n{}", failures.join("\n"));
}
