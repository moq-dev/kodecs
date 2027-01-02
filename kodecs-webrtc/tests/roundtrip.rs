#![forbid(unsafe_code)]
use kodecs_webrtc::*;
use proptest::prelude::*;
use std::num::{NonZeroU16, NonZeroUsize};

fn nz(n: usize) -> NonZeroUsize {
	NonZeroUsize::new(n).unwrap()
}
fn media(codec: Codec, units: &[&[u8]], mtu: u16) {
	let size = units.iter().map(|s| s.len()).sum();
	let sender = Packetizer::new(codec, NonZeroU16::new(mtu).unwrap(), nz(size));
	let packets = sender.packetize(units, 77, false, true).unwrap();
	assert!(packets.iter().all(|p| p.payload.len() <= mtu as usize));
	let views: Vec<_> = packets
		.iter()
		.enumerate()
		.map(|(i, p)| Payload {
			data: &p.payload,
			sequence: 65535u16.wrapping_add(i as u16),
			marker: p.marker,
			timestamp: p.timestamp,
		})
		.collect();
	let got = depacketize(codec, &views, nz(size)).unwrap();
	assert_eq!(got.iter().map(|b| b.as_ref()).collect::<Vec<_>>(), units);
	if size > 1 {
		assert_eq!(depacketize(codec, &views, nz(size - 1)), Err(Error::Limit));
	}
}

fn compound(deltas: Vec<Option<i16>>, lost: i32, ntp: u64) {
	let r = Report {
		source: 123,
		fraction_lost: 7,
		lost,
		highest_sequence: 1,
		jitter: 2,
		last_sr: 3,
		delay: 4,
	};
	let feedback = TransportCc {
		timing: Timing {
			base: 65535,
			reference: 0xffffff,
			feedback: 23,
		},
		deltas,
	};
	let members = [
		RtcpPacket::SenderReport {
			sender: 1,
			info: SenderInfo {
				ntp,
				timestamp: 1,
				packets: 2,
				octets: 3,
			},
			reports: vec![r],
		},
		RtcpPacket::ReceiverReport {
			sender: 2,
			reports: vec![r, r],
		},
		RtcpPacket::GenericNack {
			sender: 3,
			media: 4,
			lost: vec![Nack {
				pid: 65535,
				blp: 0x8001,
			}],
		},
		RtcpPacket::Pli { sender: 4, media: 5 },
		RtcpPacket::Fir {
			sender: 6,
			requests: vec![Fir {
				source: 42,
				sequence: 3,
			}],
		},
		RtcpPacket::TransportCc {
			sender: 5,
			media: 6,
			feedback,
		},
	];
	let mut data = [0; 1024];
	let n = write_rtcp_compound(&members, &mut data).unwrap();
	assert_eq!(parse_rtcp(&data[..n], 100).unwrap(), members);
	assert!(parse_rtcp(&data[..n - 1], 100).is_err());
}

#[test]
fn every_rtcp_kind_in_one_compound() {
	compound(vec![Some(1), None, Some(-300), None], -5, 1 << 40);
}

/// Each payload format splits one unit over several packets.
#[test]
fn large_units_fragment() {
	for (codec, header) in [
		(Codec::Vp8, &[][..]),
		(Codec::Vp9, &[]),
		(Codec::H264, &[0x65]),
		(Codec::H265, &[0x26, 1]),
		(Codec::Av1, &[0x30]),
	] {
		media(codec, &[&[header, &[7; 40]].concat()], 16);
	}
}

#[test]
fn csrc_and_send_time_round_trip() {
	let time = write_abs_send_time(0x12_3456).unwrap();
	let mut packet = RtpPacket::new(
		Header {
			sequence: 1,
			timestamp: 2,
			ssrc: 3,
			marker: true,
			payload_type: 97,
		},
		b"media",
	);
	packet.csrc = vec![4, 5];
	packet.profile = 0xbede;
	packet.extensions = vec![Extension { id: 3, value: &time }];
	let mut data = [0; 64];
	let len = packet.write(&mut data).unwrap();
	let parsed = RtpPacket::parse(&data[..len]).unwrap();
	assert_eq!(parsed.extensions[0].abs_send_time(), Ok(0x12_3456));
	assert_eq!(parsed, packet);
}

proptest! {
	#[test]
	fn rtp_roundtrip(sequence in any::<u16>(),timestamp in any::<u32>(),ssrc in any::<u32>(), marker in any::<bool>(), padding in any::<u8>(), csrc in prop::collection::vec(any::<u32>(),0..16),data in prop::collection::vec(any::<u8>(),0..300),two in any::<bool>()){
		let mut p=RtpPacket::new(Header{sequence,timestamp,ssrc,marker,payload_type:97},&data);
		p.csrc=csrc;p.padding=padding;p.profile=if two{0x100a}else{0xbede};
		let time=write_abs_send_time(timestamp&0xffffff).unwrap();
		let cc=write_transport_cc(sequence);
		p.extensions=vec![Extension{id:1,value:b"mid"},Extension{id:2,value:b"rid"},Extension{id:3,value:&time},Extension{id:if two{220}else{4},value:&cc}];
		let mut buf=[0;1024];
		let n=p.write(&mut buf).unwrap();
		let parsed=RtpPacket::parse(&buf[..n]).unwrap();
		prop_assert_eq!(parsed.extensions[0].identifier(),Ok("mid"));
		prop_assert_eq!(parsed.extensions[2].abs_send_time(),Ok(timestamp&0xffffff));
		prop_assert_eq!(parsed.extensions[3].transport_cc(),Ok(sequence));
		prop_assert_eq!(parsed,p);
	}

	#[test]
	fn video_roundtrip(data in prop::collection::vec(any::<u8>(),1..300),mtu in 4u16..100){
		media(Codec::Vp8,&[&data],mtu);
		media(Codec::Vp9,&[&data],mtu);
		media(Codec::H264,&[&[&[0x65][..],&data].concat()],mtu);
		media(Codec::H265,&[&[&[0x26,1][..],&data].concat()],mtu);
		media(Codec::Av1,&[&[&[0x30][..],&data].concat()],mtu);
	}

	#[test]
	fn compound_roundtrip(deltas in prop::collection::vec(prop::option::of(any::<i16>()),0..100), lost in -8388608i32..8388608,ntp in any::<u64>()){
		compound(deltas, lost, ntp);
	}
}

/// SDES accompanies every full compound (RFC 3550 section 6.1), and BYE may be 4 bytes.
#[test]
fn rtcp_skips_other_types() {
	let report = RtcpPacket::ReceiverReport {
		sender: 9,
		reports: vec![],
	};
	let mut data = [0; 8];
	report.write(&mut data).unwrap();
	let mut data = data.to_vec();
	data.extend([0x81, 202, 0, 2, 0, 0, 0, 9, 1, 1, b'x', 0]);
	data.extend([0x80, 203, 0, 0]);
	assert_eq!(parse_rtcp(&data, 0).unwrap(), [report]);
	// A truncated or non-RTCP member still fails the whole datagram.
	assert_eq!(parse_rtcp(&data[..18], 0), Err(Error::Short));
	data[21] = 100;
	assert_eq!(parse_rtcp(&data, 0), Err(Error::Rtcp));
}

/// libwebrtc sets P with a 1 to 3 byte count, even on a member that is not the last.
#[test]
fn twcc_accepts_libwebrtc_padding() {
	// One received packet: a run-length chunk of one small delta, then one pad byte.
	let member = [
		0xaf, 205, 0, 5, 0, 0, 0, 1, 0, 0, 0, 2, 0xff, 0xff, 0, 1, 0, 0, 3, 4, 0x20, 1, 8, 1,
	];
	let expected = RtcpPacket::TransportCc {
		sender: 1,
		media: 2,
		feedback: TransportCc {
			timing: Timing {
				base: 65535,
				reference: 3,
				feedback: 4,
			},
			deltas: vec![Some(8)],
		},
	};
	let data = [member, member].concat();
	assert_eq!(parse_rtcp(&data, 2).unwrap(), [expected.clone(), expected]);
	assert_eq!(parse_rtcp(&data, 1), Err(Error::Limit));
}

/// RFC 8285 section 4.2 keeps the elements before ID 0 with a length, or ID 15.
#[test]
fn one_byte_extension_terminators() {
	for stop in [0x01, 0xf0] {
		let mut data = vec![0x90, 97, 0, 1, 0, 0, 0, 2, 0, 0, 0, 3, 0xbe, 0xde, 0, 1];
		data.extend([0x10, 7, stop, 9, b'p']);
		let parsed = RtpPacket::parse(&data).unwrap();
		assert_eq!(parsed.extensions, [Extension { id: 1, value: &[7] }]);
		assert_eq!(parsed.payload, b"p");
	}
}

proptest! {
	/// Mixed sizes cover STAP-A and AP runs between fragmented units.
	#[test]
	fn multi_unit_roundtrip(sizes in prop::collection::vec(1usize..60, 1..8), mtu in 6u16..80) {
		for (codec, header) in [
			(Codec::H264, &[0x65][..]),
			(Codec::H265, &[0x26, 1]),
			(Codec::Av1, &[0x30]),
		] {
			let units: Vec<_> = sizes.iter().map(|&n| [header, &vec![7; n]].concat()).collect();
			let units: Vec<_> = units.iter().map(Vec::as_slice).collect();
			media(codec, &units, mtu);
		}
	}
}

#[test]
fn aggregates_small_nals() {
	let sender = Packetizer::new(Codec::H264, NonZeroU16::new(100).unwrap(), nz(100));
	let packets = sender.packetize(&[&[0x67, 1], &[0x28, 2]], 0, false, false).unwrap();
	// RFC 6184 STAP-A carries the highest NRI of its members.
	assert_eq!(packets.len(), 1);
	assert_eq!(packets[0].payload[..], [0x78, 0, 2, 0x67, 1, 0, 2, 0x28, 2]);
	let sender = Packetizer::new(Codec::H265, NonZeroU16::new(100).unwrap(), nz(100));
	let packets = sender
		.packetize(&[&[0x40, 1, 1], &[0x42, 2, 2]], 0, false, false)
		.unwrap();
	assert_eq!(packets.len(), 1);
	assert_eq!(packets[0].payload[..], [0x60, 1, 0, 3, 0x40, 1, 1, 0, 3, 0x42, 2, 2]);
}

#[test]
fn opus_never_fragments() {
	// One 20 ms CELT frame.
	media(Codec::Opus, &[&[0xf8, 1, 2, 3]], 4);
	let sender = Packetizer::new(Codec::Opus, NonZeroU16::new(3).unwrap(), nz(100));
	assert_eq!(sender.packetize(&[&[0xf8, 1, 2, 3]], 0, false, true), Err(Error::Limit));
}

#[test]
fn rtx_roundtrip() {
	let payload = [&rtx_prefix(65535)[..], b"media"].concat();
	assert_eq!(rtx_decapsulate(&payload), Ok((65535, &b"media"[..])));
	assert_eq!(rtx_decapsulate(&payload[..1]), Err(Error::Short));
}

fn receive(codec: Codec, packets: &[&[u8]]) -> Result<Vec<Vec<u8>>, Error> {
	let views: Vec<_> = packets
		.iter()
		.enumerate()
		.map(|(i, data)| Payload {
			data,
			sequence: i as u16,
			marker: i + 1 == packets.len(),
			timestamp: 0,
		})
		.collect();
	Ok(depacketize(codec, &views, nz(1000))?
		.iter()
		.map(|b| b.to_vec())
		.collect())
}

/// str0m writes the first entry's SSRC where RFC 5104 asks for 0.
#[test]
fn fir_ignores_media_ssrc() {
	let data = [0x84, 206, 0, 4, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, 2, 5, 0, 0, 0];
	let requests = vec![Fir { source: 2, sequence: 5 }];
	assert_eq!(parse_rtcp(&data, 0), Ok(vec![RtcpPacket::Fir { sender: 1, requests }]));
}

/// B and E delimit each spatial layer frame, not the superframe.
#[test]
fn vp9_spatial_layers() {
	assert_eq!(
		receive(Codec::Vp9, &[&[0x0c, 1], &[0x08, 2], &[0x04, 3]]),
		Ok(vec![vec![1], vec![2, 3]])
	);
	assert_eq!(receive(Codec::Vp9, &[&[0x08, 1], &[0x0c, 2]]), Err(Error::Sequence));
	assert_eq!(receive(Codec::Vp9, &[&[0x04, 1]]), Err(Error::Sequence));
	assert_eq!(receive(Codec::Vp9, &[&[0x08, 1]]), Err(Error::Sequence));
}

/// Drop the temporal delimiter and the size field, keeping the OBU extension byte.
#[test]
fn av1_received_obus() {
	// W=3: temporal delimiter, a sized frame with an extension, then an unsized frame.
	let data = [0x30, 2, 0x12, 0, 4, 0x36, 0x08, 1, 9, 0x30, 8];
	assert_eq!(
		receive(Codec::Av1, &[&data]),
		Ok(vec![vec![0x34, 0x08, 9], vec![0x30, 8]])
	);
	// A size that disagrees with the element is corrupt.
	assert_eq!(receive(Codec::Av1, &[&[0x10, 0x32, 5, 9]]), Err(Error::Payload));
}

#[test]
fn depacketizer_rejects_broken_sequences_and_unfinished_units() {
	// Sequence gap, timestamp mismatch, missing marker, extra marker.
	let good = Payload {
		sequence: 10,
		timestamp: 500,
		marker: true,
		data: &[0x10, 1, 2, 3],
	};
	assert_eq!(depacketize(Codec::Vp8, &[], nz(100)), Err(Error::Payload));
	assert_eq!(
		depacketize(
			Codec::Vp8,
			&[Payload { marker: false, ..good }, Payload { sequence: 12, ..good },],
			nz(100)
		),
		Err(Error::Sequence)
	);
	assert_eq!(
		depacketize(
			Codec::Vp8,
			&[
				Payload { marker: false, ..good },
				Payload {
					sequence: 11,
					timestamp: 501,
					..good
				},
			],
			nz(100)
		),
		Err(Error::Sequence)
	);
	assert_eq!(
		depacketize(Codec::Vp8, &[Payload { marker: false, ..good }], nz(100)),
		Err(Error::Sequence)
	);
	// H.264 FU-A start without end, and mismatched FU-A continuation header.
	assert_eq!(receive(Codec::H264, &[&[0x7c, 0x85, 1, 2]]), Err(Error::Sequence));
	assert_eq!(
		receive(Codec::H264, &[&[0x7c, 0x85, 1], &[0x7c, 0x41, 2]]),
		Err(Error::Sequence)
	);
	assert_eq!(
		receive(Codec::H264, &[&[0x7c, 0x85, 1], &[0x7c, 0x45, 2]]),
		Ok(vec![vec![0x65, 1, 2]])
	);
}

#[test]
fn sdp_encoding_helpers_and_write_answer() {
	let offer = parse_offer(include_str!("data/offers/chrome-159-whip.sdp")).unwrap();
	let mut seen_codec = 0usize;
	let mut seen_rtx = 0usize;
	for m in &offer.media {
		for e in &m.encodings {
			if e.codec().is_some() {
				seen_codec += 1;
			}
			if e.name.eq_ignore_ascii_case("rtx") {
				assert!(e.associated().is_some());
				seen_rtx += 1;
			} else {
				assert_eq!(e.associated(), None);
			}
		}
	}
	assert!(seen_codec > 0 && seen_rtx > 0);
	let mut answer = offer.clone();
	answer.setup = Setup::Passive;
	for m in &mut answer.media {
		m.direction = Direction::RecvOnly;
	}
	let text = write_answer(&offer, &answer).unwrap();
	assert_eq!(parse_answer(&text).unwrap(), answer);
}
