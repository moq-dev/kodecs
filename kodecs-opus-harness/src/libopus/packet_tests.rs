use kodecs_opus::unstable::packet::{Bandwidth, Mode, Packet, SampleRate, Toc, frame_count};

use super::{PacketApi, check};

#[test]
fn toc_matches_libopus_for_every_byte_and_rate() {
	let c = PacketApi::load();
	for byte in 0..=u8::MAX {
		let toc = Toc::new(byte);
		// SAFETY: Both functions read only the TOC byte.
		let (bandwidth, channels) = unsafe { ((c.bandwidth)(&byte), (c.channels)(&byte)) };
		let expected_bandwidth = match bandwidth {
			1101 => Bandwidth::Narrow,
			1102 => Bandwidth::Medium,
			1103 => Bandwidth::Wide,
			1104 => Bandwidth::SuperWide,
			1105 => Bandwidth::Full,
			_ => panic!("unexpected libopus bandwidth {bandwidth}"),
		};
		assert_eq!(toc.bandwidth(), expected_bandwidth, "TOC {byte:#04x}");
		assert_eq!(toc.channels(), channels as usize, "TOC {byte:#04x}");
		// RFC 6716 Table 2 gives the coding mode. Libopus exposes it only internally.
		let expected_mode = [Mode::Silk; 12]
			.into_iter()
			.chain([Mode::Hybrid; 4])
			.chain([Mode::Celt; 16])
			.nth(usize::from(byte >> 3))
			.unwrap();
		assert_eq!(toc.mode(), expected_mode, "TOC {byte:#04x}");
		for rate in [8_000, 12_000, 16_000, 24_000, 48_000] {
			let sample_rate = SampleRate::try_from(rate).unwrap();
			// SAFETY: Libopus reads only the TOC byte.
			let samples = unsafe { (c.samples_per_frame)(&byte, rate as i32) };
			assert_eq!(
				toc.samples_per_frame(sample_rate),
				samples as usize,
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
	let len = data.len() as i32;
	let mut toc = 0;
	let mut frames = [std::ptr::null(); 48];
	let mut sizes = [0; 48];
	let mut offset = 0;
	// SAFETY: Libopus may read len bytes, write up to 48 frame pointers and sizes,
	// and write the TOC byte and the payload offset. Every output points to live storage.
	let (count, status) = unsafe {
		(
			(c.frame_count)(data.as_ptr(), len),
			(c.parse)(
				data.as_ptr(),
				len,
				&mut toc,
				frames.as_mut_ptr(),
				sizes.as_mut_ptr(),
				&mut offset,
			),
		)
	};
	assert_eq!(
		frame_count(data),
		check(count).map(|count| count as usize),
		"{data:02x?}"
	);

	let ours = Packet::parse(data);
	let count = match check(status) {
		Ok(count) => count as usize,
		Err(error) => {
			assert_eq!(ours.unwrap_err(), error, "{data:02x?}");
			return;
		}
	};
	let ours = ours.unwrap();
	assert_eq!(ours.toc().byte(), toc);
	assert_eq!(ours.payload_offset(), offset as usize);
	assert_eq!(ours.frames().len(), count);
	let mut cursor = offset as usize;
	for ((frame, &size), &pointer) in ours.frames().zip(&sizes[..count]).zip(&frames[..count]) {
		let end = cursor + size as usize;
		let expected = &data[cursor..end];
		assert_eq!(frame, expected);
		assert_eq!(frame.as_ptr(), pointer);
		cursor = end;
	}
	assert_eq!(ours.padding(), &data[cursor..]);
}
