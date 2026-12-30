use super::*;
use crate::api;

/// The largest payload that `settings` sends a peer whose packets hold `segment` bytes.
fn payload(settings: &ConnInitSettings, segment: u64) -> u64 {
	let terms = settings.terms(SocketId(1));
	let peer = ConnInitSettings {
		max_segment_size: PacketSize(segment),
		max_payload_size: PacketSize(0),
		..ConnInitSettings::default()
	};
	let induction = api::induction(peer.terms(SocketId(2)), SeqNumber(0), crate::support::localhost());
	let ControlTypes::Handshake(induction) = induction.control_type else {
		panic!("a handshake");
	};
	let conclusion = api::conclusion(peer.terms(SocketId(2)), &induction, SeqNumber(0), 0, None, None);
	let ControlTypes::Handshake(conclusion) = conclusion.control_type else {
		panic!("a handshake");
	};
	match api::access(terms, &conclusion) {
		api::Access::Plain(agreed) => {
			assert_eq!(agreed.segment, segment.min(settings.max_segment_size.0));
			agreed.payload
		}
		access => panic!("{access:?}"),
	}
}

#[test]
fn negotiated_latency_matches_wire_milliseconds() {
	let settings = ConnInitSettings {
		send_latency: Duration::from_micros(120_900),
		..ConnInitSettings::default()
	};
	assert_eq!(settings.terms(SocketId(1)).send_ms, 120);
}

/// An empty stream id sends no SID extension, whose empty block a peer would refuse.
#[test]
fn an_empty_stream_id_sends_no_extension() {
	let terms = ConnInitSettings::default().terms(SocketId(1));
	let induction = api::induction(terms, SeqNumber(0), crate::support::localhost());
	let ControlTypes::Handshake(induction) = induction.control_type else {
		panic!("a handshake");
	};
	for (id, sent) in [("", None), ("a", Some("a".to_owned()))] {
		let conclusion = api::conclusion(terms, &induction, SeqNumber(0), 0, None, Some(id.into()));
		let ControlTypes::Handshake(HandshakeControlInfo {
			info: api::HandshakeVsInfo::V5(info),
			..
		}) = conclusion.control_type
		else {
			panic!("HSv5");
		};
		assert_eq!(info.sid, sent);
	}
}

/// The MSS is a whole IP packet, so a payload is the smaller MSS less the headers, and never
/// more than this side's own setting.
#[test]
fn the_payload_fits_the_smaller_mss() {
	let settings = ConnInitSettings::default();
	assert_eq!(settings.max_segment_size, PacketSize(1500));
	assert_eq!(payload(&settings, 1500), 1316);
	assert_eq!(payload(&settings, 9000), 1316);
	// What libsrt sends a caller that advertised its payload size as the MSS.
	assert_eq!(payload(&settings, 1316), 1272);
	assert_eq!(payload(&settings, 76), 32);
	let uncapped = ConnInitSettings {
		max_payload_size: PacketSize(0),
		..settings
	};
	assert_eq!(payload(&uncapped, 1500), 1456);
}
