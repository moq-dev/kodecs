//! Fuzz target bodies, shared with the regression replay. Each returns whether the
//! input parsed.
use kodecs_webrtc::{
	Codec, Payload, Protocol, RtpPacket, SrtpKey, SrtpProfile, SrtpReceiver, SrtpSender, StunMessage, demux,
	depacketize, parse_answer, parse_offer, parse_rtcp, write_offer, write_stun,
};
use std::num::NonZeroUsize;

pub mod agent;

/// An input that a stateful target reads as events. Past its end, every byte is zero.
pub struct Events<'a>(pub &'a [u8]);

impl<'a> Events<'a> {
	pub fn byte(&mut self) -> u8 {
		self.take(1).first().copied().unwrap_or(0)
	}

	/// At most this many bytes.
	pub fn take(&mut self, len: usize) -> &'a [u8] {
		let (taken, rest) = self.0.split_at(len.min(self.0.len()));
		self.0 = rest;
		taken
	}
}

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

/// A datagram, and then the same bytes as a class and attributes, which reach past the header.
pub fn webrtc_stun(data: &[u8]) -> bool {
	if let Some((&class, body)) = data.split_first() {
		let body = &body[..body.len().min(60_000) / 4 * 4];
		let mut framed = [[0, 1], [0, 0x11], [1, 1], [1, 0x11]][class as usize % 4].to_vec();
		framed.extend((body.len() as u16).to_be_bytes());
		framed.extend([0x21, 0x12, 0xa4, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
		framed.extend(body);
		stun_round_trip(&framed);
	}
	stun_round_trip(data)
}

/// Any message that parses is written back to one that reads the same.
fn stun_round_trip(data: &[u8]) -> bool {
	let Ok(message) = StunMessage::parse(data) else {
		return false;
	};
	let _ = message.verify(b"key");
	let mut out = [0; 700];
	let username = message.username.unwrap_or_default();
	let len = write_stun(&mut out, message.binding, username, Some(b"key")).unwrap();
	let again = StunMessage::parse(&out[..len]).unwrap();
	again.verify(b"key").unwrap();
	assert_eq!(again.binding, message.binding);
	assert_eq!(again.username, message.username);
	true
}

/// Any offer that parses is written back to one that reads the same. An answer only obeys more
/// rules, so it also parses as an offer.
pub fn webrtc_sdp(data: &[u8]) -> bool {
	let Ok(text) = std::str::from_utf8(data) else {
		return false;
	};
	let offer = parse_offer(text);
	if let Ok(answer) = parse_answer(text) {
		assert_eq!(offer.as_ref(), Ok(&answer));
	}
	let Ok(offer) = offer else {
		return false;
	};
	// Writing repeats the transport in each section, which can pass the size limit.
	if let Ok(text) = write_offer(&offer) {
		assert_eq!(parse_offer(&text), Ok(offer));
	}
	true
}

/// Parse a datagram as the protocol it routes to. No two protocols claim one.
pub fn webrtc_demux(data: &[u8]) -> bool {
	let protocol = demux(data);
	assert!(!webrtc_rtp(data) || matches!(protocol, Some(Protocol::Rtp | Protocol::Rtcp)));
	assert!(!webrtc_rtcp(data) || protocol == Some(Protocol::Rtcp));
	assert!(!stun_round_trip(data) || protocol == Some(Protocol::Stun));
	protocol.is_some()
}

/// A byte that picks the profile and an MKI length, then a packet. It is opened as it is, which has
/// to fail, and then sealed and opened, which has to give it back once.
pub fn webrtc_srtp(data: &[u8]) -> bool {
	let Some((&config, clear)) = data.split_first() else {
		return false;
	};
	let (profile, salt) = if config & 1 == 0 {
		(SrtpProfile::AeadAes128Gcm, 12)
	} else {
		(SrtpProfile::Aes128CmSha1_80, 14)
	};
	let identifier = &[9; 7][..usize::from(config >> 5)];
	let key = || {
		let key = SrtpKey::new(profile, [1; 16], &[2; 14][..salt]).unwrap();
		key.with_identifier(identifier).unwrap()
	};
	let mut sender = SrtpSender::new(key());
	let mut receiver = SrtpReceiver::new(key(), NonZeroUsize::new(2).unwrap());
	let mut sealed_any = false;
	for rtcp in [false, true] {
		let (protect, open): (fn(&mut SrtpSender, &mut [u8], usize) -> _, _) = if rtcp {
			(SrtpSender::protect_rtcp, open_rtcp as Open)
		} else {
			(SrtpSender::protect_rtp, open_rtp as Open)
		};
		assert!(!open(&mut receiver, clear));
		let mut sealed = clear.to_vec();
		sealed.resize(clear.len() + 27, 0);
		let Ok(len) = protect(&mut sender, &mut sealed, clear.len()) else {
			continue;
		};
		sealed.truncate(len);
		let mut opened = sealed.clone();
		let result = if rtcp {
			receiver.unprotect_rtcp(&mut opened)
		} else {
			receiver.unprotect_rtp(&mut opened)
		};
		assert_eq!(result, Ok(clear));
		assert!(!open(&mut receiver, &sealed));
		sealed_any = true;
	}
	sealed_any
}

type Open = fn(&mut SrtpReceiver, &[u8]) -> bool;

fn open_rtp(receiver: &mut SrtpReceiver, data: &[u8]) -> bool {
	receiver.unprotect_rtp(&mut data.to_vec()).is_ok()
}

fn open_rtcp(receiver: &mut SrtpReceiver, data: &[u8]) -> bool {
	receiver.unprotect_rtcp(&mut data.to_vec()).is_ok()
}
