use super::*;
use crate::{
	api::SocketType,
	protocol::{encryption::stream::*, time::Rtt},
	support::*,
};

use bytes::{Buf, Bytes};
use std::{convert::TryInto, io::Cursor};

use crate::options::*;

fn ser_des_test(pack: ControlPacket) -> Vec<u8> {
	let mut buf = vec![];
	pack.serialize(&mut buf);

	let mut cursor = Cursor::new(&buf);
	let des = ControlPacket::parse(&mut cursor, false).unwrap();
	assert_eq!(cursor.remaining(), 0);
	assert_eq!(pack, des);
	assert_eq!(pack.wire_size(), buf.len() + 28, "Packet {pack:?} wrong wire size"); // 28 is is IP+UDP buffer

	buf
}

#[test]
fn lite_ack_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(1234),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Ack(Acknowledgement::Lite(SeqNumber::new_truncate(1234))),
	});
}

#[test]
fn handshake_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			init_seq_num: SeqNumber::new_truncate(1_827_131),
			max_segment_size: PacketSize(1500),
			max_flow_size: PacketCount(25600),
			shake_type: ShakeType::Conclusion,
			socket_id: SocketId(1231),
			syn_cookie: 0,
			peer_addr: localhost(),
			info: HandshakeVsInfo::V5(HsV5Info {
				key_size: KeySize::Unspecified.as_raw(),
				ext_km: None,
				ext_hs: Some(SrtControlPacket::HandshakeResponse(SrtHandshake {
					version: VERSION,
					flags: flags::NAKREPORT | flags::TSBPDSND,
					send_latency: 3000,
					recv_latency: 12345,
				})),
				sid: None,
				unsupported: None,
				oversized_sid: false,
			}),
		}),
	});
}

#[test]
fn ack_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(113_703),
		dest_sockid: SocketId(2_453_706_529),
		control_type: ControlTypes::Ack(Acknowledgement::Full(
			SeqNumber::new_truncate(282_049_186),
			AckStatistics {
				rtt: Rtt::new(TimeSpan::from_micros(10_002), TimeSpan::from_micros(1000)).unwrap(),
				buffer_available: 1314,
				packet_receive_rate: Some(0),
				estimated_link_capacity: Some(0),
				data_receive_rate: Some(0),
			},
			FullAckSeqNumber(1),
		)),
	});
}

#[test]
fn ack2_ser_des_test() {
	let buf = ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(125_812),
		dest_sockid: SocketId(8313),
		control_type: ControlTypes::Ack2(FullAckSeqNumber(831)),
	});

	// dword 2 should have 831 in big endian, so the last two bits of the second dword
	assert_eq!((u32::from(buf[6]) << 8) + u32::from(buf[7]), 831);
}

#[test]
fn enc_size_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			init_seq_num: SeqNumber(0),
			max_segment_size: PacketSize(1816),
			max_flow_size: PacketCount(0),
			shake_type: ShakeType::Conclusion,
			socket_id: SocketId(0),
			syn_cookie: 0,
			peer_addr: localhost(),
			info: HandshakeVsInfo::V5(HsV5Info {
				key_size: KeySize::Unspecified.as_raw(),
				ext_km: None,
				ext_hs: None,
				sid: None,
				unsupported: None,
				oversized_sid: false,
			}),
		}),
	});
}

#[test]
fn sid_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			init_seq_num: SeqNumber(0),
			max_segment_size: PacketSize(1816),
			max_flow_size: PacketCount(0),
			shake_type: ShakeType::Conclusion,
			socket_id: SocketId(0),
			syn_cookie: 0,
			peer_addr: localhost(),
			info: HandshakeVsInfo::V5(HsV5Info {
				key_size: KeySize::Unspecified.as_raw(),
				ext_km: None,
				ext_hs: None,
				sid: Some("Hello hello".into()),
				unsupported: None,
				oversized_sid: false,
			}),
		}),
	});
}

#[test]
fn keepalive_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(0),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::KeepAlive,
	});
}

#[test]
fn congestion_warning_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(100),
		dest_sockid: SocketId(0x1234_5678),
		control_type: ControlTypes::CongestionWarning,
	});
}

#[test]
fn peer_error_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(100),
		dest_sockid: SocketId(0x1234_5678),
		control_type: ControlTypes::PeerError(1234),
	});
}

#[test]
fn drop_request_ser_des_test() {
	ser_des_test(ControlPacket {
		timestamp: TimeStamp::from_micros(100),
		dest_sockid: SocketId(0x1234_5678),
		control_type: ControlTypes::DropRequest {
			msg_to_drop: MsgNumber(123),
			first: SeqNumber(13),
			last: SeqNumber(100),
		},
	});
}

#[test]
fn raw_srt_packet_test() {
	// this was taken from wireshark on a packet from stransmit that crashed
	// it is a SRT reject message
	let packet_data = crate::decode_hex("FFFF000000000000000189702BFFEFF2000103010000001E00000078").unwrap();

	let packet = ControlPacket::parse(&mut Cursor::new(packet_data), false).unwrap();

	assert_eq!(
		packet,
		ControlPacket {
			timestamp: TimeStamp::from_micros(100_720),
			dest_sockid: SocketId(738_193_394),
			control_type: ControlTypes::Srt(SrtControlPacket::Reject)
		}
	)
}

#[test]
fn raw_handshake_ipv6() {
	let packet_data = crate::decode_hex("8000000000000000000002b00000000000000004000000023c3b0296000005dc00002000000000010669ead20000000000000000000000000000000001000000").unwrap();
	let packet = ControlPacket::parse(&mut Cursor::new(&packet_data[..]), true).unwrap();

	let r = ControlPacket {
		timestamp: TimeStamp::from_micros(688),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			init_seq_num: SeqNumber(1010500246),
			max_segment_size: PacketSize(1500),
			max_flow_size: PacketCount(8192),
			shake_type: ShakeType::Induction,
			socket_id: SocketId(0x0669EAD2),
			syn_cookie: 0,
			peer_addr: "::1.0.0.0".parse::<std::net::Ipv6Addr>().unwrap().octets(),
			info: HandshakeVsInfo::V4(SocketType::Datagram),
		}),
	};

	assert_eq!(packet, r);

	// reserialize it
	let mut buf = vec![];
	packet.serialize(&mut buf);

	assert_eq!(&buf[..], &packet_data[..]);
}

#[test]
fn raw_handshake_srt() {
	// this is a example HSv5 conclusion packet from the reference implementation
	let packet_data = crate::decode_hex("8000000000000000000F9EC400000000000000050000000144BEA60D000005DC00002000FFFFFFFF3D6936B6E3E405DD0100007F00000000000000000000000000010003000103010000002F00780000").unwrap();
	let packet = ControlPacket::parse(&mut Cursor::new(&packet_data[..]), false).unwrap();
	assert_eq!(
		packet,
		ControlPacket {
			timestamp: TimeStamp::from_micros(1_023_684),
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: SeqNumber(1_153_345_037),
				max_segment_size: PacketSize(1500),
				max_flow_size: PacketCount(8192),
				shake_type: ShakeType::Conclusion,
				socket_id: SocketId(1_030_305_462),
				syn_cookie: -471_595_555,
				peer_addr: localhost(),
				info: HandshakeVsInfo::V5(HsV5Info {
					key_size: KeySize::Unspecified.as_raw(),
					ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
						version: 0x01_03_01,
						flags: flags::TSBPDSND
							| flags::TSBPDRCV | flags::HAICRYPT
							| flags::TLPKTDROP | flags::REXMITFLG,
						send_latency: 120,
						recv_latency: 0
					})),
					ext_km: None,
					sid: None,
					unsupported: None,
					oversized_sid: false,
				})
			})
		}
	);

	// reserialize it
	let mut buf = vec![];
	packet.serialize(&mut buf);

	assert_eq!(&buf[..], &packet_data[..]);
}

#[test]
fn raw_handshake_sid() {
	// this is an example HSv5 conclusion packet from the reference implementation that has a
	// stream id.
	let packet_data = crate::decode_hex("800000000000000000000b1400000000000000050000000563444b2e000005dc00002000ffffffff37eb0ee52154fbd60100007f0000000000000000000000000001000300010401000000bf0014001400050003646362616867666500006a69").unwrap();
	let packet = ControlPacket::parse(&mut Cursor::new(&packet_data[..]), false).unwrap();
	assert_eq!(
		packet,
		ControlPacket {
			timestamp: TimeStamp::from_micros(2836),
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: SeqNumber(1_665_420_078),
				max_segment_size: PacketSize(1500),
				max_flow_size: PacketCount(8192),
				shake_type: ShakeType::Conclusion,
				socket_id: SocketId(0x37eb0ee5),
				syn_cookie: 559_217_622,
				peer_addr: localhost(),
				info: HandshakeVsInfo::V5(HsV5Info {
					key_size: KeySize::Unspecified.as_raw(),
					ext_km: None,
					ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
						version: 0x01_04_01,
						flags: flags::TSBPDSND
							| flags::TSBPDRCV | flags::HAICRYPT
							| flags::REXMITFLG | flags::TLPKTDROP
							| flags::NAKREPORT | flags::PACKET_FILTER,
						send_latency: 20,
						recv_latency: 20
					})),
					sid: Some(String::from("abcdefghij")),
					unsupported: None,
					oversized_sid: false,
				})
			})
		}
	);

	// reserialize it
	let mut buf = vec![];
	packet.serialize(&mut buf);

	assert_eq!(&buf[..], &packet_data[..]);
}

#[test]
fn raw_handshake_crypto() {
	// this is an example HSv5 conclusion packet from the reference implementation that has crypto data embedded.
	let packet_data = crate::decode_hex("800000000000000000175E8A0000000000000005000000036FEFB8D8000005DC00002000FFFFFFFF35E790ED5D16CCEA0100007F00000000000000000000000000010003000103010000002F01F401F40003000E122029010000000002000200000004049D75B0AC924C6E4C9EC40FEB4FE973DB1D215D426C18A2871EBF77E2646D9BAB15DBD7689AEF60EC").unwrap();
	let packet = ControlPacket::parse(&mut Cursor::new(&packet_data[..]), false).unwrap();

	assert_eq!(
		packet,
		ControlPacket {
			timestamp: TimeStamp::from_micros(1_531_530),
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(HandshakeControlInfo {
				init_seq_num: SeqNumber(1_877_981_400),
				max_segment_size: PacketSize(1_500),
				max_flow_size: PacketCount(8_192),
				shake_type: ShakeType::Conclusion,
				socket_id: SocketId(904_368_365),
				syn_cookie: 1_561_775_338,
				peer_addr: localhost(),
				info: HandshakeVsInfo::V5(HsV5Info {
					key_size: KeySize::Unspecified.as_raw(),
					ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
						version: 0x01_03_01,
						flags: flags::TSBPDSND
							| flags::TSBPDRCV | flags::HAICRYPT
							| flags::TLPKTDROP | flags::REXMITFLG,
						send_latency: 500,
						recv_latency: 500
					})),
					ext_km: Some(SrtControlPacket::KeyRefreshRequest(KeyingMaterialMessage {
						pt: KEYING_MATERIAL,
						key_flags: EVEN,
						keki: 0,
						cipher: CTR,
						salt: crate::decode_hex("9D75B0AC924C6E4C9EC40FEB4FE973DB").unwrap(),
						wrapped_keys: crate::decode_hex("1D215D426C18A2871EBF77E2646D9BAB15DBD7689AEF60EC").unwrap()
					})),
					sid: None,
					unsupported: None,
					oversized_sid: false,
				})
			})
		}
	);

	let mut buf = vec![];
	packet.serialize(&mut buf);

	assert_eq!(&buf[..], &packet_data[..])
}

#[test]
fn raw_handshake_crypto_pt2() {
	let packet_data = crate::decode_hex("8000000000000000000000000C110D94000000050000000374B7526E000005DC00002000FFFFFFFF18C1CED1F3819B720100007F00000000000000000000000000020003000103010000003F03E803E80004000E12202901000000000200020000000404D3B3D84BE1188A4EBDA4DA16EA65D522D82DE544E1BE06B6ED8128BF15AA4E18EC50EAA95546B101").unwrap();
	let _packet = ControlPacket::parse(&mut Cursor::new(&packet_data[..]), false).unwrap();
	dbg!(&_packet);
}

#[test]
fn short_ack() {
	// this is a packet received from the reference implementation that crashed the parser
	let packet_data = crate::decode_hex("800200000000000e000246e5d96d5e1a389c24780000452900007bb000001fa9").unwrap();

	let _cp = ControlPacket::parse(&mut Cursor::new(packet_data), false).unwrap();
}

#[test]
fn test_reject_reason_deser_ser() {
	assert_eq!(
		Ok(RejectReason::Server(ServerRejectReason::Unimplemented)),
		<i32 as TryInto<RejectReason>>::try_into(RejectReason::Server(ServerRejectReason::Unimplemented).into())
	);
}

#[test]
fn test_unordered_hs_extensions() {
	//Taken from Wireshark dump of FFMPEG connection handshake
	let packet_data = crate::decode_hex(concat!(
		"80000000000000000000dea800000000",
		"000000050004000751dca3b8000005b8",
		"00002000ffffffff025c84b8da7ee4e7",
		"0100007f000000000000000000000000",
		"0001000300010402000000bf003c003c",
		"000500033a3a212365683d7500000078",
		"00030012122029010000000002000200",
		"00000408437937d8c23ce2090754c5a7",
		"a9e608c14631aef7ac0b8a46b77b8c0b",
		"97d4061e565dcb86e4c5cc3701e1f992",
		"a5b2de3651c937c94f3333a6"
	))
	.unwrap();

	let packet = ControlPacket::parse(&mut Cursor::new(packet_data), false).unwrap();
	let reference = ControlPacket {
		timestamp: TimeStamp::from_micros(57000),
		dest_sockid: SocketId(0),
		control_type: ControlTypes::Handshake(HandshakeControlInfo {
			init_seq_num: SeqNumber(1373414328),
			max_segment_size: PacketSize(1464),
			max_flow_size: PacketCount(8192),
			shake_type: ShakeType::Conclusion,
			socket_id: SocketId(0x025C84B8),
			syn_cookie: 0xda7ee4e7u32 as i32,
			peer_addr: localhost(),
			info: HandshakeVsInfo::V5(HsV5Info {
				key_size: KeySize::AES256.as_raw(),
				ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
					version: 0x01_04_02,
					flags: flags::TSBPDSND
						| flags::TSBPDRCV | flags::HAICRYPT
						| flags::TLPKTDROP | flags::NAKREPORT
						| flags::REXMITFLG | flags::PACKET_FILTER,
					send_latency: 60,
					recv_latency: 60,
				})),
				ext_km: Some(SrtControlPacket::KeyRefreshRequest(KeyingMaterialMessage {
					pt: KEYING_MATERIAL,
					key_flags: EVEN,
					keki: 0,
					cipher: CTR,
					salt: crate::decode_hex("437937d8c23ce2090754c5a7a9e608c1").unwrap(),
					wrapped_keys: crate::decode_hex(
						"4631aef7ac0b8a46b77b8c0b97d4061e565dcb86e4c5cc3701e1f992a5b2de3651c937c94f3333a6",
					)
					.unwrap(),
				})),
				unsupported: None,
				oversized_sid: false,
				sid: Some("#!::u=hex".into()),
			}),
		}),
	};

	assert_eq!(packet, reference);
}

/// libsrt skips an extension it doesn't know and stops at a zero command or a block that
/// overruns the packet, where this parser used to drop the whole handshake.
#[test]
fn unknown_extensions_are_skipped_as_libsrt_does() {
	let conclusion = |extensions: &[u8]| {
		let mut bytes = crate::decode_hex(concat!(
			"80000000000000000000000000000000",
			"000000050000000400000001000005dc",
			"00002000ffffffff0000000100000000",
			"0100007f000000000000000000000000",
		))
		.unwrap();
		bytes.extend_from_slice(extensions);
		ControlPacket::parse(&mut Cursor::new(bytes), false).unwrap()
	};
	let sid = |packet: ControlPacket| match packet.control_type {
		ControlTypes::Handshake(HandshakeControlInfo {
			info: HandshakeVsInfo::V5(info),
			..
		}) => info.sid,
		other => panic!("expected a handshake, got {other:?}"),
	};
	// A stream id "abcd", after an unknown type 9 block of one word.
	let stream_id = [0, 5, 0, 1, b'd', b'c', b'b', b'a'];
	let unknown = [0, 9, 0, 1, 1, 2, 3, 4];
	assert_eq!(
		sid(conclusion(&[&unknown[..], &stream_id[..]].concat())),
		Some("abcd".into())
	);
	// A zero command ends the extensions before the stream id.
	assert_eq!(sid(conclusion(&[&[0, 0, 0, 0][..], &stream_id[..]].concat())), None);
	// So does a block claiming more words than remain.
	assert_eq!(sid(conclusion(&[0, 5, 0, 9, b'd', b'c', b'b', b'a'])), None);
}

proptest::proptest! {
	/// Whatever a peer sends that parses serializes to as many bytes as it claims, which parse
	/// back to the same packet.
	#[test]
	fn parsed_packets_round_trip(
		control_type in proptest::prop_oneof![0u16..=8, proptest::strategy::Just(0x7fff)],
		reserved in proptest::prop_oneof![0u16..=8, proptest::prelude::any::<u16>()],
		add_info: u32,
		timestamp: u32,
		dest_sockid: u32,
		body in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..160),
	) {
		let mut raw = Vec::new();
		raw.put_u16(control_type | (1 << 15));
		raw.put_u16(reserved);
		raw.put_u32(add_info);
		raw.put_u32(timestamp);
		raw.put_u32(dest_sockid);
		raw.extend_from_slice(&body);
		let Ok(packet) = ControlPacket::parse(&mut &raw[..], false) else {
			return Ok(());
		};
		let mut buf = Vec::new();
		packet.serialize(&mut buf);
		proptest::prop_assert_eq!(packet.wire_size(), buf.len() + 28);
		let reparsed = ControlPacket::parse(&mut &buf[..], false);
		proptest::prop_assert_eq!(reparsed, Ok(packet));
	}
}

#[test]
fn stream_id_wire_limit_includes_padding() {
	let mut packet = ControlPacket {
		timestamp: TimeStamp::MIN,
		dest_sockid: SocketId(1),
		control_type: ControlTypes::Srt(SrtControlPacket::StreamId("x".repeat(512))),
	};
	let mut bytes = ser_des_test(packet.clone());
	bytes.clear();
	packet.control_type = ControlTypes::Srt(SrtControlPacket::StreamId("x".repeat(513)));
	packet.serialize(&mut bytes);
	assert_eq!(
		ControlPacket::parse(&mut &bytes[..], false),
		Err(PacketParseError::BadSrtExtensionMessage)
	);
}

#[test]
fn split_control_buffer_is_consumed_and_decoded() {
	let packet = ControlPacket {
		timestamp: TimeStamp::from_micros(7),
		dest_sockid: SocketId(9),
		control_type: ControlTypes::KeepAlive,
	};
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	let first = bytes[..5].to_vec();
	let second = Bytes::copy_from_slice(&bytes[5..]);
	let mut chained = Bytes::copy_from_slice(&first).chain(second);
	assert_eq!(ControlPacket::parse(&mut chained, false).unwrap(), packet);
	assert_eq!(chained.remaining(), 0);
}

/// The losses `list` names, each range expanded.
fn expand(list: &[u32]) -> Vec<u32> {
	CompressedLossList(list.to_vec())
		.iter_ranges()
		.flat_map(|(first, last)| std::iter::successors(Some(first), move |seq| (*seq < last).then(|| *seq + 1)))
		.map(|number| number.0)
		.collect()
}

const RANGE: u32 = 1 << 31;

#[test]
fn losses_expand() {
	for (losses, words) in [
		(&[13, 14, 15, 16, 17, 18, 19][..], &[13 | RANGE, 19][..]),
		(
			&[1, 2, 3, 4, 5, 9, 11, 12, 13, 16, 17],
			&[1 | RANGE, 5, 9, 11 | RANGE, 13, 16 | RANGE, 17],
		),
		(&[15, 16], &[15 | RANGE, 16]),
		(&[1_687_761_238, 1_687_761_239], &[1_687_761_238 | RANGE, 1_687_761_239]),
	] {
		assert_eq!(expand(words), losses);
		let list: CompressedLossList = losses.iter().map(|number| SeqNumber(*number)).collect();
		assert_eq!(list.0, words);
	}
}

/// A range needs packets.
#[test]
fn a_backwards_range_lists_nothing() {
	assert_eq!(api::range(SeqNumber(10), SeqNumber(10)), None);
	assert_eq!(api::range(SeqNumber(10), SeqNumber(1)), None);
}

/// A peer's malformed range never panics or runs away: it counts as its start alone.
#[test]
fn malformed_ranges() {
	assert_eq!(expand(&[10 | RANGE]), [10], "unterminated");
	assert_eq!(expand(&[10 | RANGE, 10]), [10], "empty");
	assert_eq!(expand(&[10 | RANGE, 5, 7]), [10, 7], "backwards");
}

#[test]
fn srt_control_ser_des_test() {
	for control in [
		SrtControlPacket::HandshakeRequest(SrtHandshake {
			version: VERSION,
			flags: 0,
			send_latency: 4000,
			recv_latency: 3000,
		}),
		SrtControlPacket::StreamId("Hellohelloheloo".into()),
	] {
		ser_des_test(ControlPacket {
			timestamp: TimeStamp::from_micros(123_141),
			dest_sockid: SocketId(123),
			control_type: ControlTypes::Srt(control),
		});
	}
}

/// Logs show neither key material nor what a caller put in its handshake.
#[test]
fn debug_redacts_keys_and_handshakes() {
	let keys = KeyingMaterialMessage {
		pt: KEYING_MATERIAL,
		key_flags: EVEN,
		keki: 0,
		cipher: CTR,
		salt: vec![0xab; 16],
		wrapped_keys: vec![0xcd; 24],
	};
	let packet = |control_type| {
		Packet::from(ControlPacket {
			timestamp: TimeStamp(1),
			dest_sockid: SocketId(2),
			control_type,
		})
	};
	let refresh = packet(ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(keys.clone())));
	assert_eq!(format!("{refresh:?}"), "{ts=1 dst=2 Srt(KeyRefreshRequest)}");
	let handshake = packet(ControlTypes::Handshake(HandshakeControlInfo {
		init_seq_num: SeqNumber(0),
		max_segment_size: PacketSize(1500),
		max_flow_size: PacketCount(1),
		shake_type: ShakeType::Conclusion,
		socket_id: SocketId(1),
		syn_cookie: 0,
		peer_addr: localhost(),
		info: HandshakeVsInfo::V5(HsV5Info {
			ext_km: Some(SrtControlPacket::KeyRefreshRequest(keys)),
			sid: Some("secret".into()),
			..HsV5Info::default()
		}),
	}));
	assert_eq!(format!("{handshake:?}"), "{ts=1 dst=2 Handshake(Conclusion)}");
}
