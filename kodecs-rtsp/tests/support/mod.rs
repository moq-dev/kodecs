//! The stable regression suite and the nightly shims run the same input.
use kodecs_rtsp::{Codec, Credentials, Description, Instant, Session};
use std::num::NonZeroUsize;

const URL: &str = "rtsp://camera/live";
const NOW: Instant = Instant::ZERO;

pub fn rtsp_response(mut data: &[u8]) -> bool {
	let credentials = Credentials::new("user", "password", "test-only").unwrap();
	let mut s = Session::new(URL, Some(credentials)).unwrap();
	while !data.is_empty() {
		if s.transmit(NOW).is_err() {
			return false;
		}
		let before = data.len();
		if s.receive(NOW, &mut data).is_err() {
			return false;
		}
		assert!(data.len() < before);
	}
	s.finish().is_ok()
}

pub fn sdp(data: &[u8]) -> bool {
	let Ok(description) = Description::parse(URL, data) else {
		return false;
	};
	for stream in description.streams {
		let track = stream.track();
		assert_eq!(track.is_none(), matches!(stream.codec(), Codec::Unsupported));
		if let Some(track) = track {
			assert_ne!(track.stream().clock_rate(), 0);
			assert!(!track.stream().control().is_empty());
			assert_eq!(track.stream(), &stream);
		}
	}
	true
}

pub fn auth_challenge(data: &[u8]) -> bool {
	// Use a real 401 to reach the same challenge selection and header writer as a client.
	if data.len() > u16::MAX as usize {
		return false;
	}
	let credentials = Credentials::new("user", "password", "test-only").unwrap();
	let mut s = Session::new(URL, Some(credentials)).unwrap();
	s.transmit(NOW).unwrap().unwrap();
	let challenge = [
		b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: ".as_slice(),
		data,
		b"\r\n\r\n",
	]
	.concat();
	s.receive(NOW, &mut challenge.as_slice()).is_ok() && s.transmit(NOW).unwrap().is_some()
}

fn receiver<T: Copy>(media: &str) -> kodecs_rtsp::Depacketizer<T> {
	let text = format!("v=0\nm={media}\n");
	let description = Description::parse(URL, text.as_bytes()).unwrap();
	kodecs_rtsp::Depacketizer::new(
		&description.streams[0].track().unwrap(),
		NonZeroUsize::new(u16::MAX as usize).unwrap(),
	)
	.unwrap()
}

const OPUS: &str = "audio 0 RTP/AVP 96\na=rtpmap:96 opus/48000/2";

pub fn rtp(data: &[u8]) -> bool {
	receiver(OPUS).rtp((), data).is_ok()
}

pub fn rtcp(data: &[u8]) -> bool {
	let mut d = receiver(OPUS);
	d.rtp((), &[128, 96, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]).unwrap();
	d.rtcp(data).is_ok()
}

// Reach the depacketizers even when the fuzzer hasn't discovered an RTP
// header yet. Each record has a marker/loss/timestamp byte, a length and
// that many payload bytes. A truncated final record uses all remaining bytes.
fn packets(media: &str, mut data: &[u8]) -> bool {
	let mut d = receiver(media);
	let mut seq = 0u16;
	let mut ts = 0u32;
	let mut emitted = false;
	let mut origin = None;
	while let [flags, n, rest @ ..] = data {
		let (body, tail) = rest.split_at(usize::from(*n).min(rest.len()));
		data = tail;
		seq = seq.wrapping_add(if flags & 2 != 0 { 2 } else { 1 });
		ts = ts.wrapping_add((flags >> 2).into());
		let mut packet = vec![128, 96 | ((flags & 1) << 7)];
		packet.extend_from_slice(&seq.to_be_bytes());
		packet.extend_from_slice(&ts.to_be_bytes());
		packet.extend_from_slice(&1u32.to_be_bytes());
		packet.extend_from_slice(body);
		let Ok(batch) = d.rtp(seq, &packet) else { return false };
		let current = i64::from(ts.wrapping_sub(*origin.get_or_insert(ts)));
		for frame in batch.frames {
			assert!(!frame.data.is_empty());
			assert!(frame.data.len() <= u16::MAX as usize);
			// A timestamp change can also flush an unmarked video picture.
			if frame.samples.is_none() && frame.timestamp != current {
				assert_eq!(flags & 2, 0);
				assert_eq!(frame.timestamp, current - i64::from(flags >> 2));
				assert_eq!(frame.received, seq.wrapping_sub(1));
			} else {
				assert_eq!(frame.received, seq);
			}
			if frame.samples.is_none() {
				assert!(frame.data.starts_with(&[0, 0, 0, 1]));
			}
			emitted = true;
		}
	}
	emitted
}

pub fn rtp_h264(data: &[u8]) -> bool {
	packets(
		"video 0 RTP/AVP 96\na=rtpmap:96 H264/90000\na=fmtp:96 packetization-mode=1",
		data,
	)
}

pub fn rtp_h265(data: &[u8]) -> bool {
	packets("video 0 RTP/AVP 96\na=rtpmap:96 H265/90000", data)
}

pub fn rtp_aac(data: &[u8]) -> bool {
	packets(
		"audio 0 RTP/AVP 96\na=rtpmap:96 mpeg4-generic/48000/2\na=fmtp:96 config=1190",
		data,
	)
}

pub fn rtp_opus(data: &[u8]) -> bool {
	packets(OPUS, data)
}
