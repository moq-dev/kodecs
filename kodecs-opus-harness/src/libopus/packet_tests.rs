use kodecs_opus::packet;

use super::{Build, Library, check, symbol};
use crate::Version;

type PacketParse = unsafe extern "C" fn(*const u8, i32, *mut u8, *mut *const u8, *mut i16, *mut i32) -> i32;

struct PacketApi {
	parse: PacketParse,
	has_lbrr: unsafe extern "C" fn(*const u8, i32) -> i32,
	samples_per_frame: unsafe extern "C" fn(*const u8, i32) -> i32,
}

impl PacketApi {
	fn load() -> Self {
		let library = &Library::load(Version::V1_6_1, Build::Scalar)._library;
		// SAFETY: The signatures match opus.h and Library holds the code in a static.
		unsafe {
			Self {
				parse: symbol(library, "opus_packet_parse"),
				has_lbrr: symbol(library, "opus_packet_has_lbrr"),
				samples_per_frame: symbol(library, "opus_packet_get_samples_per_frame"),
			}
		}
	}
}

#[test]
fn samples_per_frame_matches_libopus_for_every_byte_and_rate() {
	let c = PacketApi::load();
	for byte in 0..=u8::MAX {
		for rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
			// SAFETY: libopus reads only the TOC byte.
			let samples = unsafe { (c.samples_per_frame)(&byte, rate as i32) };
			assert_eq!(
				packet::samples_per_frame(&[byte], kodecs_opus::SampleRate::try_from(rate).unwrap()),
				Some(samples as usize),
				"TOC {byte:#04x}, {rate} Hz"
			);
		}
	}
}

#[test]
fn framing_matches_libopus() {
	let c = PacketApi::load();

	compare(&c, &[]);
	for toc in 0..=u8::MAX {
		compare(&c, &[toc]);
		for header in 0..=u8::MAX {
			let packet = [toc, header, 0, 0, 1, 252, 255, 11, 22];
			for len in [2, 3, packet.len()] {
				compare(&c, &packet[..len]);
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
		compare(&c, &packet);
	}
}

fn compare(c: &PacketApi, data: &[u8]) {
	let mut sizes = [0; 48];
	// SAFETY: Libopus may read data.len() bytes and write up to 48 frame sizes.
	// The other output pointers are optional.
	let status = unsafe {
		(c.parse)(
			data.as_ptr(),
			data.len() as i32,
			std::ptr::null_mut(),
			std::ptr::null_mut(),
			sizes.as_mut_ptr(),
			std::ptr::null_mut(),
		)
	};
	let expected = check(status).map(|count| sizes[..count as usize].iter().map(|&size| size as usize).collect());
	assert_eq!(packet::frame_sizes(data), expected, "{data:02x?}");
	// libopus reads the TOC before checking the length and skips framing checks
	// entirely for CELT. The Rust inspector validates framing in all modes.
	let lbrr = expected.and_then(|_| {
		// SAFETY: a parsed packet has a TOC and data.len() readable bytes.
		check(unsafe { (c.has_lbrr)(data.as_ptr(), data.len() as i32) }).map(|flag| flag != 0)
	});
	assert_eq!(packet::has_lbrr(data), lbrr, "{data:02x?}");
}
