//! Exercise the browser-facing wire paths on native Rust and bare WebAssembly.
//!
//! SDP and STUN use checked-in browser/RFC vectors. The SRTP packet is the RFC 3711 appendix
//! B.3 vector, and the RTP/RTCP bytes are fixed wire values from the corresponding RFC layouts.
//! These independent bytes make a one-byte change trap in the Node run.
#![forbid(unsafe_code)]

use bytes::Bytes;
use kodecs_webrtc::*;
use std::num::{NonZeroU16, NonZeroUsize};

const SDP_WHIP_FNV: u64 = 13_808_498_807_055_108_511;
const SDP_WHEP_FNV: u64 = 1_711_482_563_843_456_648;
// Captured from an independent native scalar run with the same fixed key and RTP header.
const EXPECTED_GCM: &[u8] = &[
	0x80, 0x60, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0xb0, 0x09, 0x70, 0xd7, 0x76, 0xc3, 0x26,
	0xcc, 0x4f, 0x7a, 0xdd, 0x1a, 0x04, 0x47, 0x19, 0x81, 0xb2, 0xdc, 0xa8,
];

fn sdp() {
	for (text, wanted) in [
		(
			include_str!("../tests/data/offers/chrome-159-whip.sdp"),
			Direction::SendOnly,
		),
		(
			include_str!("../tests/data/offers/chrome-159-whep.sdp"),
			Direction::RecvOnly,
		),
	] {
		let offer = parse_offer(text).unwrap();
		assert_eq!(offer.media.len(), 2);
		assert!(offer.media.iter().all(|media| media.direction == wanted));
		let written = write_offer(&offer).unwrap();
		assert_eq!(parse_offer(&written).unwrap(), offer);
		let expected = if wanted == Direction::SendOnly {
			SDP_WHIP_FNV
		} else {
			SDP_WHEP_FNV
		};
		assert_eq!(fnv(written.as_bytes()), expected);
	}
}

fn stun() {
	// RFC 5769 section 2.1, including MESSAGE-INTEGRITY and FINGERPRINT.
	let request = hex("00010058 2112a442 b7e7a701 bc34d686 fa87dfae
		 80220010 5354554e 20746573 7420636c 69656e74
		 00240004 6e0001ff
		 80290008 932ff9b1 51263b36
		 00060009 6576746a 3a683676 59202020
		 00080014 9aeaa70c bfd8cb56 781ef2b5 b2d3f249 c1b571a2
		 80280004 e57a3bcf");
	let parsed = StunMessage::parse(&request).unwrap();
	parsed.verify(b"VOkJxbRl1RmTxUk/WvJxBt").unwrap();
	assert_eq!(
		parsed.binding.transaction,
		[0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae]
	);
	assert_eq!(parsed.username, Some(&b"evtj:h6vY"[..]));
	assert_eq!(parsed.binding.priority, Some(0x6e00_01ff));

	let mut out = [0; 700];
	let binding = Binding {
		priority: Some(0x6e00_01ff),
		role: Some(Role::Controlled(0x932f_f9b1_5126_3b36)),
		..Binding::new(Class::Request, parsed.binding.transaction)
	};
	let len = write_stun(&mut out, binding, b"evtj:h6vY", Some(b"VOkJxbRl1RmTxUk/WvJxBt")).unwrap();
	let written = StunMessage::parse(&out[..len]).unwrap();
	written.verify(b"VOkJxbRl1RmTxUk/WvJxBt").unwrap();
	assert_eq!(written.binding, binding);
}

fn rtp_rtcp() {
	let packetizer = Packetizer::new(
		Codec::H264,
		NonZeroU16::new(100).unwrap(),
		NonZeroUsize::new(100).unwrap(),
	);
	let packets = packetizer
		.packetize(&[&[0x67, 1], &[0x28, 2]], 77, false, false)
		.unwrap();
	assert_eq!(packets.len(), 1);
	assert_eq!(&packets[0].payload[..], [0x78, 0, 2, 0x67, 1, 0, 2, 0x28, 2]);
	let payload = Payload {
		sequence: 9,
		timestamp: 77,
		marker: true,
		data: &packets[0].payload,
	};
	assert_eq!(
		depacketize(Codec::H264, &[payload], NonZeroUsize::new(100).unwrap()).unwrap(),
		[Bytes::from_static(&[0x67, 1]), Bytes::from_static(&[0x28, 2])]
	);

	let header = Header {
		marker: true,
		payload_type: 96,
		sequence: 9,
		timestamp: 77,
		ssrc: 0x0102_0304,
	};
	let mut rtp = [0; 32];
	let len = RtpPacket::new(header, b"payload").write(&mut rtp).unwrap();
	assert_eq!(
		&rtp[..len],
		[
			0x80, 0xe0, 0, 9, 0, 0, 0, 77, 1, 2, 3, 4, b'p', b'a', b'y', b'l', b'o', b'a', b'd'
		]
	);
	assert_eq!(RtpPacket::parse(&rtp[..len]).unwrap().payload, b"payload");

	let pli = RtcpPacket::Pli { sender: 1, media: 2 };
	let mut rtcp = [0; 16];
	let len = pli.write(&mut rtcp).unwrap();
	assert_eq!(&rtcp[..len], [0x81, 206, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]);
	assert_eq!(parse_rtcp(&rtcp[..len], 1), Ok(vec![pli]));
}

fn srtp() {
	// RFC 3711 appendix B.3, AES-CM-128 with HMAC-SHA1-80.
	let master = [
		0xe1, 0xf9, 0x7a, 0x0d, 0x3e, 0x01, 0x8b, 0xe0, 0xd6, 0x4f, 0xa3, 0x2c, 0x06, 0xde, 0x41, 0x39,
	];
	let salt = [
		0x0e, 0xc6, 0x75, 0xad, 0x49, 0x8a, 0xfe, 0xeb, 0xb6, 0x96, 0x0b, 0x3a, 0xab, 0xe6,
	];
	let key = || SrtpKey::new(SrtpProfile::Aes128CmSha1_80, master, &salt).unwrap();
	let mut sender = SrtpSender::new(key());
	let mut receiver = SrtpReceiver::new(key(), NonZeroUsize::MIN);
	let mut packet = [0xab; 38];
	packet[..12].copy_from_slice(&[0x80, 0x0f, 0x12, 0x34, 0xde, 0xca, 0xfb, 0xad, 0xca, 0xfe, 0xba, 0xbe]);
	assert_eq!(sender.protect_rtp(&mut packet, 28), Ok(38));
	assert_eq!(
		&packet[12..],
		[
			0x4e, 0x55, 0xdc, 0x4c, 0xe7, 0x99, 0x78, 0xd8, 0x8c, 0xa4, 0xd2, 0x15, 0x94, 0x9d, 0x24, 0x02, 0xb7, 0x8d,
			0x6a, 0xcc, 0x99, 0xea, 0x17, 0x9b, 0x8d, 0xbb,
		]
	);
	assert_eq!(receiver.unprotect_rtp(&mut packet).unwrap()[12..], [0xab; 16]);

	// The browser profile follows the same encrypt/decrypt path as the scalar test above.
	let key = SrtpKey::new(SrtpProfile::AeadAes128Gcm, [5; 16], &[6; 12]).unwrap();
	let mut sender = SrtpSender::new(key);
	let key = SrtpKey::new(SrtpProfile::AeadAes128Gcm, [5; 16], &[6; 12]).unwrap();
	let mut receiver = SrtpReceiver::new(key, NonZeroUsize::MIN);
	let mut packet = [0; 64];
	let len = RtpPacket::new(
		Header {
			marker: false,
			payload_type: 96,
			sequence: 1,
			timestamp: 2,
			ssrc: 3,
		},
		b"gcm",
	)
	.write(&mut packet)
	.unwrap();
	let len = sender.protect_rtp(&mut packet, len).unwrap();
	assert_eq!(&packet[..len], EXPECTED_GCM);
	assert_eq!(&receiver.unprotect_rtp(&mut packet[..len]).unwrap()[12..], b"gcm");
}

fn ring() {
	let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
	let stream = Stream {
		ssrc: 0x0102_0304,
		payload_type: 96,
		first_sequence: 100,
	};
	let mut viewer = ring
		.subscribe(
			stream,
			Stream {
				ssrc: 0x0506_0708,
				payload_type: 97,
				first_sequence: 200,
			},
			5,
		)
		.unwrap();
	ring.push(CodecPacket {
		payload: Bytes::from_static(b"fanout"),
		marker: true,
		timestamp: 7,
	})
	.unwrap();
	let mut scratch = [0; 64];
	let transmission = viewer.send(&ring, 0, &[], &mut scratch).unwrap().unwrap();
	let mut packet = transmission.header.to_vec();
	packet.extend_from_slice(transmission.payload);
	assert_eq!(
		packet,
		[
			0x80, 0xe0, 0, 100, 0, 0, 0, 12, 1, 2, 3, 4, b'f', b'a', b'n', b'o', b'u', b't'
		]
	);
}

fn seals_from_the_shared_ring() {
	let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
	let stream = |ssrc, payload_type| Stream {
		ssrc,
		payload_type,
		first_sequence: 65535,
	};
	for profile in [SrtpProfile::AeadAes128Gcm, SrtpProfile::Aes128CmSha1_80] {
		let salt = if profile == SrtpProfile::AeadAes128Gcm { 12 } else { 14 };
		let key = || SrtpKey::new(profile, [5; 16], &[6; 14][..salt]).unwrap();
		let mut sender = SrtpSender::new(key());
		let mut receiver = SrtpReceiver::new(key(), NonZeroUsize::new(2).unwrap());
		let mut viewer = ring.subscribe(stream(1, 96), stream(2, 97), 5).unwrap();
		let mut out = [0; 128];
		assert_eq!(sender.send(&ring, &mut viewer, 0, &[], &mut out), Ok(None));
		for byte in 0..2 {
			ring.push(CodecPacket {
				payload: Bytes::from(vec![byte; 30]),
				marker: true,
				timestamp: 1,
			})
			.unwrap();
		}
		assert_eq!(
			sender.send(&ring, &mut viewer, 0, &[], &mut out[..45]),
			Err(Error::Short)
		);
		for (byte, sequence) in [(0, 65535), (1, 0)] {
			let exts = if sequence == 0 {
				&[Extension { id: 1, value: b"mid" }][..]
			} else {
				&[][..]
			};
			let rtp_profile = if exts.is_empty() { 0 } else { 0xbede };
			let len = sender
				.send(&ring, &mut viewer, rtp_profile, exts, &mut out)
				.unwrap()
				.unwrap();
			let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
			let packet = RtpPacket::parse(clear).unwrap();
			assert_eq!((packet.header.sequence, packet.header.timestamp), (sequence, 6));
			assert_eq!(packet.payload, [byte; 30]);
			assert_eq!(packet.extensions, exts);
		}
		assert_eq!(
			sender.retransmit(&ring, &mut viewer, 0, 0, &[], &mut out[..47]),
			Err(Error::Short)
		);
		for expected in [65535, 0] {
			let len = sender
				.retransmit(&ring, &mut viewer, 0, 0, &[], &mut out)
				.unwrap()
				.unwrap();
			let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
			let packet = RtpPacket::parse(clear).unwrap();
			assert_eq!((packet.header.ssrc, packet.header.sequence), (2, expected));
			assert_eq!(rtx_decapsulate(packet.payload), Ok((0, &[1; 30][..])));
		}
		assert_eq!(sender.retransmit(&ring, &mut viewer, 9, 0, &[], &mut out), Ok(None));
	}
}

fn check() {
	sdp();
	stun();
	rtp_rtcp();
	srtp();
	ring();
	seals_from_the_shared_ring();
}

fn hex(text: &str) -> Vec<u8> {
	let digits: String = text.split_whitespace().collect();
	digits
		.as_bytes()
		.as_chunks::<2>()
		.0
		.iter()
		.map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
		.collect()
}

fn fnv(bytes: &[u8]) -> u64 {
	bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
		(hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
	})
}

fn main() {
	check();
}

#[test]
fn parity() {
	check();
}
