use kodecs_opus::packet;

use super::{Build, Library, SampleRate};
use crate::Version;

fn library() -> &'static Library {
	Library::load(Version::V1_6_1, Build::Scalar)
}

#[test]
fn samples_per_frame_matches_libopus_for_every_byte_and_rate() {
	for byte in 0..=u8::MAX {
		for rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
			let rate = SampleRate::try_from(rate).unwrap();
			let samples = library().samples_per_frame(&[byte], rate);
			assert_eq!(
				packet::samples_per_frame(&[byte], rate),
				samples,
				"TOC {byte:#04x}, {rate:?}"
			);
		}
	}
}

#[test]
fn framing_matches_libopus() {
	compare(&[]);
	for toc in 0..=u8::MAX {
		compare(&[toc]);
		for header in 0..=u8::MAX {
			let packet = [toc, header, 0, 0, 1, 252, 255, 11, 22];
			for len in [2, 3, packet.len()] {
				compare(&packet[..len]);
			}
		}
	}

	for packet in [
		vec![0; 1276],                                                 // Largest single frame.
		vec![0; 1277],                                                 // Oversized implicit frame.
		[&[1][..], &[0; 2550]].concat(),                               // Two maximal CBR frames.
		[&[2, 255, 255][..], &[0; 2550]].concat(),                     // Two maximal VBR frames.
		[&[2, 255, 255][..], &[0; 2549]].concat(),                     // Distinct maximal and near-maximal frames.
		[&[0x83, 48][..], &[0; 48 * 1275]].concat(),                   // 48 maximal frames of 2.5 ms.
		[&[0x83, 49][..], &[0; 49]].concat(),                          // 49 frames would exceed 120 ms.
		[&[3, 0x42, 255, 255, 1, 11, 22][..], &[0xaa; 509]].concat(),  // Chained padding.
		[&[3, 0xc3, 2, 252, 0, 1][..], &[0; 254], &[21, 22]].concat(), // VBR with padding.
	] {
		compare(&packet);
	}
}

fn compare(data: &[u8]) {
	assert_eq!(packet::frame_sizes(data), library().frame_sizes(data), "{data:02x?}");
	assert_eq!(packet::has_lbrr(data), library().has_lbrr(data), "{data:02x?}");
}
