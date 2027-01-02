//! Run with `swole bench -p kodecs-rtsp`. Rates count slice payload bytes,
//! excluding RTP and FU headers, for a picture fragmented across 32 packets.
use kodecs_rtsp::{Depacketizer, Description, Frame, Track};
use std::num::NonZeroUsize;
use swole::{bench, black_box};

const PACKETS: u16 = 32;
const PAYLOAD: usize = 1200;
const BYTES: usize = PACKETS as usize * PAYLOAD;

struct Picture {
	track: Track,
	packets: Vec<Vec<u8>>,
}

fn picture(codec: &str) -> Picture {
	let (format, header, fu, kind): (_, &[u8], &[u8], u8) = match codec {
		"h264" => ("H264/90000\na=fmtp:96 packetization-mode=1", &[0x65], &[0x7c], 5),
		"h265" => ("H265/90000", &[38, 1], &[98, 1], 19),
		_ => unreachable!(),
	};
	let sdp = format!("v=0\nm=video 0 RTP/AVP 96\na=rtpmap:96 {format}\n");
	let stream = Description::parse("rtsp://camera/live", sdp.as_bytes())
		.unwrap()
		.streams
		.remove(0);
	let mut expected = [b"\0\0\0\x01".as_slice(), header].concat();
	let mut packets = Vec::new();
	for seq in 0..PACKETS {
		let last = seq == PACKETS - 1;
		let mut rtp = vec![128, if last { 224 } else { 96 }];
		rtp.extend_from_slice(&seq.to_be_bytes());
		rtp.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 1]);
		rtp.extend_from_slice(fu);
		rtp.push(
			kind | if seq == 0 {
				128
			} else if last {
				64
			} else {
				0
			},
		);
		let data = [0x84 + seq as u8; PAYLOAD];
		rtp.extend_from_slice(&data);
		expected.extend_from_slice(&data);
		packets.push(rtp);
	}
	let picture = Picture {
		track: stream.track().unwrap(),
		packets,
	};
	let frame = annex_b(&picture);
	assert_eq!(frame.loss, 0);
	assert_eq!(frame.data.as_ref(), expected);
	picture
}

#[bench(args = ["h264", "h265"], setup = picture, bytes = BYTES)]
fn annex_b(picture: &Picture) -> Frame<()> {
	let mut receiver = Depacketizer::new(&picture.track, NonZeroUsize::new(BYTES + 6).unwrap()).unwrap();
	let mut frames = picture
		.packets
		.iter()
		.flat_map(|packet| receiver.rtp((), packet).unwrap().frames);
	let frame = frames.next().unwrap();
	assert!(frames.next().is_none());
	frame
}

#[bench(setup = || (vec![0x84; BYTES], vec![0u8; BYTES]), bytes = BYTES)]
fn memcpy((src, dst): &mut (Vec<u8>, Vec<u8>)) {
	dst.copy_from_slice(src);
	black_box(dst);
}

fn main() {
	swole::main();
}
