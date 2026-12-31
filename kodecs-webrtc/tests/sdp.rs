//! Offers that Chrome 159, Firefox 162 and Safari 27.2 made for WHIP (sendonly) and WHEP
//! (recvonly), with `max-bundle`. Each file is `localDescription.sdp` as captured.
#![forbid(unsafe_code)]
use kodecs_webrtc::*;
use proptest::prelude::*;
use std::net::SocketAddr;

const OFFERS: [(&str, &str); 6] = [
	("chrome whip", include_str!("data/offers/chrome-159-whip.sdp")),
	("chrome whep", include_str!("data/offers/chrome-159-whep.sdp")),
	("firefox whip", include_str!("data/offers/firefox-162-whip.sdp")),
	("firefox whep", include_str!("data/offers/firefox-162-whep.sdp")),
	("safari whip", include_str!("data/offers/safari-27-whip.sdp")),
	("safari whep", include_str!("data/offers/safari-27-whep.sdp")),
];

/// The minimal section and session that the rejection tests break.
const MINIMAL: &str = "v=0\r\no=- 1 2 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\na=group:BUNDLE a v\r\n\
	m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=mid:a\r\na=ice-ufrag:abcd\r\na=ice-pwd:0123456789012345678901\r\n\
	a=fingerprint:sha-256 00:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D:0E:0F:10:11:12:13:14:15:16:17:18:19:1a:1b:1c:1d:1e:1f\r\n\
	a=setup:actpass\r\na=rtcp-mux\r\na=rtpmap:111 opus/48000/2\r\n\
	m=video 9 UDP/TLS/RTP/SAVPF 96 97\r\na=mid:v\r\na=rtcp-mux\r\na=rtpmap:96 H264/90000\r\n\
	a=rtpmap:97 rtx/90000\r\na=fmtp:97 apt=96\r\n";

#[test]
fn browser_offers() {
	for (name, text) in OFFERS {
		let offer = parse_offer(text).unwrap_or_else(|e| panic!("{name}: {e}"));
		assert_eq!(offer.setup, Setup::ActPass, "{name}");
		assert_eq!(offer.ice_options, ["trickle"], "{name}");
		assert!(!offer.ice_lite);
		// Every browser hides its addresses behind mDNS names.
		assert!(offer.candidates.is_empty(), "{name}");
		let [audio, video] = &offer.media[..] else {
			panic!("{name}: {} sections", offer.media.len())
		};
		assert_eq!((audio.kind, video.kind), (MediaKind::Audio, MediaKind::Video));
		assert_eq!((audio.mid.as_str(), video.mid.as_str()), ("0", "1"));
		let direction = if name.ends_with("whip") {
			Direction::SendOnly
		} else {
			Direction::RecvOnly
		};
		for media in [audio, video] {
			assert!(!media.rejected, "{name}");
			assert_eq!(media.direction, direction, "{name}");
			let mid = media
				.extensions
				.iter()
				.any(|x| x.uri == "urn:ietf:params:rtp-hdrext:sdes:mid");
			assert!(mid, "{name}");
		}
		assert!(audio.encodings.iter().any(|e| e.codec() == Some(Codec::Opus)));
		let vp8 = video.encodings.iter().find(|e| e.codec() == Some(Codec::Vp8)).unwrap();
		let all = Feedback {
			nack: true,
			pli: true,
			fir: true,
			transport_cc: true,
		};
		assert_eq!(vp8.feedback, all, "{name}");
		assert!(
			video.encodings.iter().any(|e| e.associated() == Some(vp8.payload_type)),
			"{name}"
		);

		let written = write_offer(&offer).unwrap();
		assert_eq!(parse_offer(&written).unwrap(), offer, "{name}");
	}
	let firefox = parse_offer(OFFERS[2].1).unwrap();
	assert_eq!(firefox.id, 6052079483703404249);
	assert_eq!(firefox.username_fragment, "55d209a9");
	assert_eq!(firefox.fingerprint[..3], [0x97, 0x65, 0x50]);
	assert!(firefox.end_of_candidates);
	assert_eq!(firefox.media[0].extensions[1].direction, Some(Direction::RecvOnly));
}

/// Take the first codec of each section and its retransmission format, as a gateway would.
fn answer(offer: &Description) -> Description {
	let mut answer = offer.clone();
	answer.ice_lite = true;
	answer.setup = Setup::Passive;
	answer.username_fragment = "server00".into();
	answer.candidates = vec![HostCandidate {
		address: "192.0.2.1:3478".parse::<SocketAddr>().unwrap().try_into().unwrap(),
		priority: 2130706431,
	}];
	answer.end_of_candidates = true;
	let reverse = |way| match way {
		Direction::SendOnly => Direction::RecvOnly,
		Direction::RecvOnly => Direction::SendOnly,
		way => way,
	};
	for media in &mut answer.media {
		media.direction = reverse(media.direction);
		for extension in &mut media.extensions {
			extension.direction = extension.direction.map(reverse);
		}
		let first = media
			.encodings
			.iter()
			.find(|e| e.codec().is_some())
			.unwrap()
			.payload_type;
		media
			.encodings
			.retain(|e| e.payload_type == first || e.associated() == Some(first));
	}
	answer
}

#[test]
fn answers_to_browsers() {
	for (name, text) in OFFERS {
		let offer = parse_offer(text).unwrap();
		let answer = answer(&offer);
		let written = write_answer(&offer, &answer).unwrap_or_else(|e| panic!("{name}: {e}"));
		assert_eq!(parse_answer(&written).unwrap(), answer, "{name}");
		assert_eq!(written.matches("a=candidate:").count(), 1);

		// Refusing video keeps its place.
		let mut audio_only = answer.clone();
		let video = &mut audio_only.media[1];
		video.rejected = true;
		video.direction = Direction::Inactive;
		video.reduced_size = false;
		video.encodings.clear();
		video.extensions.clear();
		let written = write_answer(&offer, &audio_only).unwrap();
		assert!(written.contains("a=group:BUNDLE 0\r\n"));
		assert_eq!(parse_answer(&written).unwrap(), audio_only, "{name}");
	}
}

/// Retransmissions must restore to the format that the offer said, or the two sides disagree.
#[test]
fn answers_keep_rtx_pairs() {
	let offer = parse_offer(OFFERS[0].1).unwrap();
	let mut answer = answer(&offer);
	answer.media[1].encodings = offer.media[1].encodings.clone();
	check_answer(&offer, &answer).unwrap();
	let mut rtx = answer.media[1]
		.encodings
		.iter_mut()
		.filter(|e| e.associated().is_some());
	let (a, b) = (rtx.next().unwrap(), rtx.next().unwrap());
	std::mem::swap(&mut a.parameters, &mut b.parameters);
	assert_eq!(check_answer(&offer, &answer), Err(SdpError::Answer));
}

#[test]
fn debug_hides_the_password() {
	let offer = parse_offer(OFFERS[0].1).unwrap();
	let shown = format!("{offer:?}");
	assert!(shown.contains(&offer.username_fragment) && !shown.contains(&offer.password));
}

#[test]
fn answers_must_match_their_offer() {
	let offer = parse_offer(OFFERS[0].1).unwrap();
	let good = answer(&offer);
	check_answer(&offer, &good).unwrap();
	type Break = (&'static str, fn(&mut Description), SdpError);
	let breaks: [Break; 11] = [
		("missing section", |a| drop(a.media.pop()), SdpError::Answer),
		("swapped sections", |a| a.media.swap(0, 1), SdpError::Answer),
		("renamed section", |a| a.media[0].mid = "x".into(), SdpError::Answer),
		(
			"sends to a sender",
			|a| a.media[0].direction = Direction::SendRecv,
			SdpError::Answer,
		),
		(
			"unoffered format",
			|a| a.media[0].encodings[0].payload_type = 125,
			SdpError::Answer,
		),
		(
			"renamed format",
			|a| a.media[0].encodings[0].name = "PCMU".into(),
			SdpError::Answer,
		),
		(
			"unoffered feedback",
			|a| a.media[0].encodings[0].feedback.pli = true,
			SdpError::Answer,
		),
		(
			"unoffered extension",
			|a| a.media[0].extensions[0].uri = "urn:x".into(),
			SdpError::Answer,
		),
		(
			"extension sent to a sender",
			|a| a.media[0].extensions[0].direction = Some(Direction::SendRecv),
			SdpError::Answer,
		),
		("undecided role", |a| a.setup = Setup::ActPass, SdpError::Setup),
		(
			"lost codec",
			|a| a.media[1].encodings.retain(|e| e.associated().is_some()),
			SdpError::Payload,
		),
	];
	for (name, change, error) in breaks {
		let mut answer = good.clone();
		change(&mut answer);
		assert_eq!(check_answer(&offer, &answer), Err(error), "{name}");
		assert_eq!(write_answer(&offer, &answer), Err(error), "{name}");
	}
	// An offer that already chose leaves one role, and two lite agents never connect.
	let mut passive = offer.clone();
	passive.setup = Setup::Passive;
	assert_eq!(check_answer(&passive, &good), Err(SdpError::Answer));
	let mut lite = offer;
	lite.ice_lite = true;
	assert_eq!(check_answer(&lite, &good), Err(SdpError::Answer));
}

#[test]
fn contradictions_fail() {
	let offer = parse_offer(MINIMAL).unwrap();
	assert_eq!(offer.media[0].direction, Direction::SendRecv);
	assert_eq!(parse_answer(MINIMAL), Err(SdpError::Setup), "an answer picks a role");
	assert_eq!(parse_offer(&MINIMAL.replace("\r\n", "\n")).unwrap(), offer);
	let long = "x".repeat(65536);
	let cases: &[(&str, &str, SdpError)] = &[
		("v=0", "v=1", SdpError::Syntax),
		("s=-\r\n", "", SdpError::Syntax),
		("t=0 0\r\n", "", SdpError::Syntax),
		("s=-", "s=\u{1}", SdpError::Syntax),
		("t=0 0", "nonsense", SdpError::Syntax),
		("t=0 0", "t=0 0\r\n", SdpError::Syntax),
		("t=0 0", "t=0 0\r\no=- 1 2 IN IP4 0.0.0.0", SdpError::Syntax),
		("s=-", &long, SdpError::Limit),
		("o=- 1 2", "o=- 1 -2", SdpError::Origin),
		("o=- 1 2", "o=- 99999999999999999999 2", SdpError::Origin),
		("m=audio", "m=application", SdpError::Media),
		("m=audio 9 ", "m=audio 65536 ", SdpError::Media),
		("SAVPF 111", "SAVPF", SdpError::Media),
		("UDP/TLS/RTP/SAVPF 111", "RTP/AVP 111", SdpError::Media),
		(
			"m=audio 9 UDP/TLS/RTP/SAVPF 111",
			"m=audio 9 UDP/TLS/RTP/SAVPF 111 111",
			SdpError::Duplicate,
		),
		(
			"m=audio 9 UDP/TLS/RTP/SAVPF 111",
			"m=audio 9 UDP/TLS/RTP/SAVPF 111 72",
			SdpError::Payload,
		),
		("a=group:BUNDLE a v\r\n", "", SdpError::Bundle),
		("BUNDLE a v", "BUNDLE a", SdpError::Bundle),
		("BUNDLE a v", "BUNDLE a a", SdpError::Bundle),
		("BUNDLE a v", "BUNDLE a v w", SdpError::Bundle),
		("BUNDLE a v", "BUNDLE a w", SdpError::Bundle),
		("BUNDLE a v", "BUNDLE a v\r\na=group:BUNDLE a v", SdpError::Duplicate),
		("a=mid:v\r\n", "", SdpError::Bundle),
		("a=mid:v", "a=mid:a", SdpError::Bundle),
		("a=mid:v", "a=mid:v\r\na=mid:v", SdpError::Duplicate),
		("a=mid:v", "a=mid:v w", SdpError::Mid),
		("a=mid:v\r\na=rtcp-mux\r\n", "a=mid:v\r\n", SdpError::Mux),
		("a=ice-ufrag:abcd\r\n", "", SdpError::Ice),
		("a=ice-ufrag:abcd", "a=ice-ufrag:abc", SdpError::Ice),
		("a=ice-ufrag:abcd", "a=ice-ufrag:ab:cd", SdpError::Ice),
		(
			"a=ice-ufrag:abcd",
			"a=ice-ufrag:abcd\r\na=ice-ufrag:abcd",
			SdpError::Duplicate,
		),
		("a=ice-pwd:0", "a=ice-pwd:", SdpError::Ice),
		("sha-256 00:", "sha-256 ", SdpError::Fingerprint),
		("sha-256 00:", "sha-1 00:", SdpError::Fingerprint),
		("a=setup:actpass", "a=setup:holdconn", SdpError::Setup),
		("a=setup:actpass\r\n", "", SdpError::Setup),
		("a=mid:a", "a=mid:a\r\na=sendonly\r\na=recvonly", SdpError::Duplicate),
		("opus/48000/2", "opus", SdpError::Payload),
		("opus/48000/2", "opus/0", SdpError::Payload),
		("opus/48000/2", "opus/48000/2/2", SdpError::Payload),
		("a=rtpmap:111 opus/48000/2\r\n", "", SdpError::Payload),
		(
			"a=rtpmap:111 opus/48000/2",
			"a=rtpmap:111 opus/48000/2\r\na=rtpmap:111 PCMU/8000",
			SdpError::Duplicate,
		),
		("a=fmtp:97 apt=96", "a=fmtp:97 apt=97", SdpError::Payload),
		("a=fmtp:97 apt=96", "a=fmtp:97 apt=98", SdpError::Payload),
		("a=fmtp:97 apt=96\r\n", "", SdpError::Payload),
		(
			"SAVPF 96 97",
			"SAVPF 96 97 111\r\na=rtpmap:111 VP8/90000",
			SdpError::Payload,
		),
		("a=mid:a", "a=mid:a\r\na=extmap:15 urn:x", SdpError::Extension),
		("a=mid:a", "a=mid:a\r\na=extmap:0 urn:x", SdpError::Extension),
		("a=mid:a", "a=mid:a\r\na=extmap:256 urn:x", SdpError::Extension),
		("a=mid:a", "a=mid:a\r\na=extmap:1", SdpError::Extension),
		("a=mid:a", "a=mid:a\r\na=extmap:1/both urn:x", SdpError::Extension),
		(
			"a=mid:a",
			"a=mid:a\r\na=extmap:1 urn:x\r\na=extmap:1 urn:y",
			SdpError::Duplicate,
		),
		(
			"a=mid:a",
			"a=mid:a\r\na=candidate:1 1 udp 1 1.2.3 9 typ host",
			SdpError::Candidate,
		),
		(
			"a=mid:a",
			"a=mid:a\r\na=candidate:1 1 udp 1 1::2::3 9 typ host",
			SdpError::Candidate,
		),
		(
			"a=mid:a",
			"a=mid:a\r\na=candidate:1 1 udp x 192.0.2.1 9 typ host",
			SdpError::Candidate,
		),
		(
			"a=mid:a",
			"a=mid:a\r\na=candidate:1 1 udp 1 192.0.2.1 9 host",
			SdpError::Candidate,
		),
	];
	for (from, to, error) in cases {
		assert!(MINIMAL.contains(from), "{from}");
		let text = MINIMAL.replacen(from, to, 1);
		let label = &to[..to.len().min(80)];
		assert_eq!(parse_offer(&text).as_ref().err(), Some(error), "{from:?} -> {label:?}");
	}
	// The same extension ID with two meanings in one bundle.
	let clash = MINIMAL
		.replace("a=mid:a", "a=mid:a\r\na=extmap:1 urn:x")
		.replace("a=mid:v", "a=mid:v\r\na=extmap:1 urn:y");
	assert_eq!(parse_offer(&clash), Err(SdpError::Extension));
}

#[test]
fn sections_and_defaults() {
	// Port zero refuses a section, unless it is bundle-only.
	let refused = MINIMAL
		.replace("m=video 9", "m=video 0")
		.replace("BUNDLE a v", "BUNDLE a");
	let offer = parse_offer(&refused).unwrap();
	assert!(offer.media[1].rejected);
	let bundled = MINIMAL
		.replace("m=video 9", "m=video 0")
		.replace("a=mid:v", "a=mid:v\r\na=bundle-only");
	assert_eq!(parse_offer(&bundled).unwrap(), parse_offer(MINIMAL).unwrap());

	// The first section that BUNDLE names has the transport, wherever it is.
	let second = "a=mid:v\r\na=ice-ufrag:wxyz\r\na=ice-pwd:abcdefghijklmnopqrstuv\r\na=setup:active\r\n\
		a=fingerprint:SHA-256 FF:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D:0E:0F:10:11:12:13:14:15:16:17:18:19:1a:1b:1c:1d:1e:1f";
	let text = MINIMAL.replace("a=mid:v", second);
	assert_eq!(parse_offer(&text).unwrap().username_fragment, "abcd");
	let text = text.replace("BUNDLE a v", "BUNDLE v a");
	let offer = parse_offer(&text).unwrap();
	assert_eq!(offer.username_fragment, "wxyz");
	assert_eq!((offer.setup, offer.fingerprint[0]), (Setup::Active, 255));

	let wildcard = MINIMAL.replace("a=mid:v", "a=mid:v\r\na=rtcp-fb:* nack pli");
	let offer = parse_offer(&wildcard).unwrap();
	assert!(
		offer.media[1]
			.encodings
			.iter()
			.all(|e| e.feedback.pli && !e.feedback.nack)
	);
	assert!(!offer.media[0].encodings[0].feedback.pli);

	let statics = MINIMAL.replace("SAVPF 111", "SAVPF 111 0 9");
	let audio = &parse_offer(&statics).unwrap().media[0];
	assert_eq!(
		(audio.encodings[1].name.as_str(), audio.encodings[1].clock_rate),
		("PCMU", 8000)
	);
}

/// Candidate literals are exactly the ones that std reads, whatever is unusable among them.
#[test]
fn candidate_literals() {
	let hosts = [
		"192.0.2.1",
		"255.1.1.1",
		"0.0.0.0",
		"1.2.3",
		"1.2.3.4.5",
		"01.2.3.4",
		"1.2.3.256",
		"1.2.3.",
		"2001:db8::1",
		"::1",
		"::",
		"1::",
		"1:2:3:4:5:6:7:8",
		"1:2:3:4:5:6:7::",
		"::2:3:4:5:6:7:8",
		"1:2:3:4::5:6:7:8",
		"1:2:3:4:5:6:7",
		"64:ff9b::1.2.3.4",
		"1.2.3.4::",
		"1:2:3:4:5:6:1.2.3.4",
		"1:2:3:4:5:6:7:1.2.3.4",
		"::ffff:1.2.3.4",
		"fe80::1",
		"ff02::1",
		":::",
		":1",
		"1:",
		"1::2::3",
		"12345::",
		"::g",
		"::1.2.3",
		"::1.2.3.4:5",
	];
	for host in hosts {
		let line = format!("a=mid:a\r\na=candidate:1 1 UDP 7 {host} 4000 typ host generation 0");
		let parsed = parse_offer(&MINIMAL.replace("a=mid:a", &line)).map(|d| d.candidates);
		let expected = match host.parse::<std::net::IpAddr>() {
			Err(_) => Err(SdpError::Candidate),
			Ok(std::net::IpAddr::V6(ip)) if ip.to_ipv4_mapped().is_some() => Ok(vec![]),
			Ok(ip) => Ok(Address::try_from(SocketAddr::new(ip, 4000))
				.map(|address| HostCandidate { address, priority: 7 })
				.into_iter()
				.collect()),
		};
		assert_eq!(parsed, expected, "{host}");
	}
}

fn direction() -> impl Strategy<Value = Direction> {
	(0..4usize).prop_map(|i| {
		[
			Direction::SendRecv,
			Direction::SendOnly,
			Direction::RecvOnly,
			Direction::Inactive,
		][i]
	})
}

prop_compose! {
	fn description()(id: u64, version: u64, ice_lite: bool, end_of_candidates: bool, fingerprint: [u8; 32],
		username_fragment in "[a-zA-Z0-9+/]{4,32}", password in "[a-zA-Z0-9+/]{22,40}",
		ice_options in prop::collection::vec("[a-z][a-z0-9-]{0,8}", 0..3),
		candidates in prop::collection::vec((any::<Result<[u8; 4], [u8; 16]>>(), 1u16.., 1u32..0x8000_0000), 0..4),
		sections in prop::collection::vec((any::<bool>(), 0..8u8, direction(), any::<bool>(),
			prop::collection::btree_map(96..128u8, ("[A-Za-z0-9-]{1,8}", 1u32.., prop::option::of(1u8..), "([!-~]([ -~]{0,20}[!-~])?)?", any::<[bool; 4]>()), 1..5),
			prop::collection::btree_map(1..15u8, prop::option::of(direction()), 0..4)), 1..4),
	) -> Description {
		let mut media: Vec<Media> = Vec::new();
		for (i, (video, reject, direction, reduced_size, formats, extensions)) in sections.into_iter().enumerate() {
			// Keep one section, and payload types apart between them.
			let rejected = reject == 0 && i != 0;
			let base = i as u8 * 10;
			let encodings = formats.into_iter().take(if rejected { 0 } else { 9 }).enumerate()
				.map(|(n, (_, (name, clock_rate, channels, parameters, [nack, pli, fir, transport_cc])))| Encoding {
					payload_type: 96 + base + n as u8,
					name: format!("x{name}"),
					clock_rate, channels, parameters,
					feedback: Feedback { nack, pli, fir, transport_cc },
				}).collect();
			let extensions = extensions.into_iter().filter(|_| !rejected)
				.map(|(id, direction)| HeaderExtension { id, uri: format!("urn:x:{id}"), direction }).collect();
			media.push(Media {
				kind: if video { MediaKind::Video } else { MediaKind::Audio },
				mid: format!("m{i}"),
				rejected,
				direction: if rejected { Direction::Inactive } else { direction },
				reduced_size: reduced_size && !rejected,
				encodings, extensions,
			});
		}
		let candidates = candidates.into_iter().filter_map(|(ip, port, priority)| {
			let address = match ip { Ok(v4) => SocketAddr::from((v4, port)), Err(v6) => SocketAddr::from((v6, port)) };
			Some(HostCandidate { address: address.try_into().ok()?, priority })
		}).collect();
		Description { id, version, ice_lite, ice_options, username_fragment, password, fingerprint, setup: Setup::Active,
			candidates, end_of_candidates, media }
	}
}

proptest! {
	#[test]
	fn round_trip(d in description()) {
		let text = write_offer(&d).unwrap();
		prop_assert!(text.lines().all(|line| line.as_bytes()[1] == b'='));
		prop_assert_eq!(parse_offer(&text).unwrap(), d);
	}

	/// Whatever survives damage is still a description this crate can write and read back.
	#[test]
	fn damaged_offers(which in 0..OFFERS.len(), edits in prop::collection::vec((any::<prop::sample::Index>(), any::<prop::sample::Index>(), 0..3u8), 1..6)) {
		let mut lines: Vec<&str> = OFFERS[which].1.lines().collect();
		for (at, other, kind) in edits {
			let (i, j) = (at.index(lines.len()), other.index(lines.len()));
			match kind {
				0 => drop(lines.remove(i)),
				1 => lines.swap(i, j),
				_ => lines.insert(i, lines[j]),
			}
		}
		if let Ok(d) = parse_offer(&lines.join("\r\n")) {
			prop_assert_eq!(parse_offer(&write_offer(&d).unwrap()).unwrap(), d);
		}
	}
}

/// The smallest offer and its answer survive being written.
#[test]
fn a_minimal_answer_round_trips() {
	let offer = parse_offer(MINIMAL).unwrap();
	let answer = answer(&offer);
	let written = write_answer(&offer, &answer).unwrap();
	assert_eq!(parse_answer(&written).unwrap(), answer);
}
