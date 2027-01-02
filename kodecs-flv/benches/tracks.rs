//! Validate and consume an enhanced video message with interleaved timed and untimed tracks.
use kodecs_flv::{Tracks, VideoMessage, VideoPacket};
use swole::bench;

fn message(count: usize) -> Vec<u8> {
	let mut body = vec![0x96, 0x21];
	for i in 0..count {
		if i % 2 == 0 {
			body.extend_from_slice(b"avc1\x01\0\0\x04\xff\xff\xffx");
		} else {
			body.extend_from_slice(b"av01\x02\0\0\x01y");
		}
	}
	body
}

#[bench(args = [2, 1024], setup = message, items = |count| count)]
fn flv_tracks(body: &[u8]) -> i64 {
	let VideoMessage::Enhanced(VideoPacket::CodedFrames {
		tracks: Tracks::ManyCodecs { tracks },
		..
	}) = VideoMessage::parse(body).unwrap()
	else {
		panic!("expected coded frames")
	};
	tracks
		.iter()
		.map(|track| i64::from(track.id) + i64::from(track.data.composition_time) + i64::from(track.data.payload[0]))
		.sum()
}

fn main() {
	swole::main();
}
