//! Independently replay the former checked record walk on mixed-codec video.
use kodecs_flv::{CodecTrack, CodedFrame, Error, FourCC, TrackList, Tracks, VideoMessage, VideoPacket};

type Record<'a> = CodecTrack<CodedFrame<'a>>;

fn shorten<'a, 'b: 'a>(list: TrackList<'b, Record<'b>>) -> TrackList<'a, Record<'a>> {
	list
}

fn decode(body: &[u8]) -> Result<Vec<Record<'_>>, Error> {
	let VideoMessage::Enhanced(VideoPacket::CodedFrames {
		tracks: Tracks::ManyCodecs { tracks },
		..
	}) = VideoMessage::parse(body)?
	else {
		panic!("wrong packet or layout")
	};
	let records = shorten(tracks).iter().collect::<Vec<_>>();
	assert!(tracks.iter().eq(records.iter().copied()));
	Ok(records)
}

fn reference(mut bytes: &[u8]) -> Result<Vec<Record<'_>>, Error> {
	let mut records = Vec::new();
	loop {
		let (header, rest) = bytes.split_at_checked(8).ok_or(Error::Short)?;
		let codec = FourCC(header[..4].try_into().unwrap());
		let size = u32::from_be_bytes([0, header[5], header[6], header[7]]) as usize;
		let (payload, tail) = rest.split_at_checked(size).ok_or(Error::Short)?;
		let (composition_time, payload) = match codec {
			FourCC::AVC1 | FourCC::HVC1 | FourCC::VVC1 => {
				let (cts, data) = payload.split_at_checked(3).ok_or(Error::Short)?;
				(i32::from_be_bytes([cts[0], cts[1], cts[2], 0]) >> 8, data)
			}
			_ => (0, payload),
		};
		records.push(CodecTrack {
			codec,
			id: header[4],
			data: CodedFrame {
				composition_time,
				payload,
			},
		});
		if tail.is_empty() {
			return Ok(records);
		}
		bytes = tail;
	}
}

fn compare(body: &[u8]) {
	assert_eq!(decode(body), reference(&body[2..]), "{body:x?}");
}

#[test]
fn mixed_tracks_and_damaged_messages() {
	let mut body = vec![0x96, 0x21];
	for (id, codec, payload) in [
		(0, b"av01", b"".as_slice()),
		(2, b"avc1", b"\x80\x00\x01abc"),
		(2, b"hvc1", b"\x7f\xff\xff"),
		(255, b"vvc1", b"\xff\xff\xffx"),
	] {
		body.extend(codec);
		body.extend([id, 0, 0, payload.len() as u8]);
		body.extend(payload);
		compare(&body);
	}
	for i in 2..body.len() {
		compare(&body[..i]);
		for mask in [1, 0xff] {
			body[i] ^= mask;
			compare(&body);
			body[i] ^= mask;
		}
	}
}
