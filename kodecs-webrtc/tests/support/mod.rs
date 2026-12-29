//! Fuzz target bodies, shared with the regression replay. Each returns whether the
//! input parsed.
use kodecs_webrtc::{Codec, Payload, RtpPacket, depacketize, parse_rtcp};
use std::num::NonZeroUsize;

pub fn webrtc_rtp(data: &[u8]) -> bool {
	RtpPacket::parse(data).is_ok()
}

pub fn webrtc_rtcp(data: &[u8]) -> bool {
	parse_rtcp(data, u16::MAX as usize).is_ok()
}

/// A codec byte, then one frame of packets, each after a length byte.
pub fn webrtc_codec(data: &[u8]) -> bool {
	const CODECS: [Codec; 6] = [
		Codec::H264,
		Codec::H265,
		Codec::Opus,
		Codec::Vp8,
		Codec::Vp9,
		Codec::Av1,
	];
	let Some((&codec, mut rest)) = data.split_first() else {
		return false;
	};
	let mut packets: Vec<Payload<'_>> = Vec::new();
	while let Some((&len, tail)) = rest.split_first() {
		let (data, next) = tail.split_at(tail.len().min(len as usize));
		packets.push(Payload {
			sequence: packets.len() as u16,
			timestamp: 0,
			marker: next.is_empty(),
			data,
		});
		rest = next;
	}
	let codec = CODECS[codec as usize % CODECS.len()];
	depacketize(codec, &packets, NonZeroUsize::new(4096).unwrap()).is_ok()
}
