use super::*;
use crate::Credentials;
use bytes::Bytes;
use proptest::prelude::*;
use std::time::Duration;

#[test]
fn auto_traits() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<crate::Session>();
	check::<crate::Depacketizer<()>>();
}

const fn ms(millis: u64) -> Instant {
	Instant::from_elapsed(Duration::from_millis(millis))
}

const SDP: &[u8] = b"v=0\r\na=control:*\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1\r\na=control:trackID=0\r\n";

fn response(cseq: u32, extra: &str, body: &[u8]) -> Vec<u8> {
	format!(
		"RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}Content-Length: {}\r\nContent-Type: application/sdp\r\n\r\n",
		body.len()
	)
	.into_bytes()
	.into_iter()
	.chain(body.iter().copied())
	.collect()
}

/// Feed one whole reply and return what it produced.
fn feed(s: &mut Session, now: Instant, mut input: &[u8]) -> Result<Option<Event>, Error> {
	let event = s.receive(now, &mut input)?;
	assert!(input.is_empty());
	Ok(event)
}

fn sent(s: &mut Session, now: Instant) -> String {
	let request = s.transmit(now).unwrap().unwrap();
	str::from_utf8(&request).unwrap().to_owned()
}

/// Stream the one video track of `SDP` on channels 0 and 1. The next reply is number 4.
fn streaming(session: &str) -> Session {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	for reply in [
		response(1, "", SDP),
		response(
			2,
			&format!("Session: {session}\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n"),
			&[],
		),
		response(3, "", &[]),
	] {
		sent(&mut s, Instant::ZERO);
		assert!(feed(&mut s, Instant::ZERO, &reply).unwrap().is_some());
	}
	s
}

fn described(url: &str, headers: &str, sdp: &[u8]) -> (Session, Description) {
	let mut s = Session::new(url, None).unwrap();
	sent(&mut s, Instant::ZERO);
	match feed(&mut s, Instant::ZERO, &response(1, headers, sdp)).unwrap() {
		Some(Event::Described(description)) => (s, description),
		event => panic!("{event:?}"),
	}
}

#[test]
fn starts_and_parses_split_response() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let request = s.transmit(Instant::ZERO).unwrap().unwrap();
	assert!(
		String::from_utf8(request.to_vec())
			.unwrap()
			.starts_with("DESCRIBE rtsp://camera/live")
	);

	let body = response(1, "Content-Base: rtsp://camera/live/\r\n", SDP);
	let mut event = None;
	for chunk in body.chunks(3) {
		let mut input = chunk;
		event = s.receive(ms(1), &mut input).unwrap();
	}
	assert!(matches!(event, Some(Event::Described(_))));
	let setup = s.transmit(ms(1)).unwrap().unwrap();
	assert!(
		String::from_utf8(setup.to_vec())
			.unwrap()
			.starts_with("SETUP rtsp://camera/live/trackID=0")
	);
}

#[test]
fn setup_play_and_interleaved_frame() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let described = response(1, "Session: sid;timeout=60\r\n", SDP);
	let mut input = described.as_slice();
	assert!(matches!(
		s.receive(Instant::ZERO, &mut input).unwrap(),
		Some(Event::Described(_))
	));
	let _ = s.transmit(Instant::ZERO);
	let setup_response = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
		&[],
	);
	let mut input = setup_response.as_slice();
	assert!(matches!(
		s.receive(Instant::ZERO, &mut input).unwrap(),
		Some(Event::Setup { stream: 0, .. })
	));
	let play = s.transmit(Instant::ZERO).unwrap().unwrap();
	assert!(
		String::from_utf8(play.to_vec())
			.unwrap()
			.starts_with("PLAY rtsp://camera/live")
	);
	let play_response = response(3, "Session: sid\r\n", &[]);
	let mut input = play_response.as_slice();
	assert!(matches!(s.receive(ms(10), &mut input).unwrap(), Some(Event::Playing(info)) if info.is_empty()));

	let mut frame = b"$\x00\x00\x03abc".as_slice();
	assert!(
		matches!(s.receive(ms(10), &mut frame).unwrap(), Some(Event::Rtp { stream: 0, payload }) if payload == Bytes::from_static(b"abc"))
	);
	let mut rtcp = b"$\x01\x00\x03def".as_slice();
	assert!(
		matches!(s.receive(ms(10), &mut rtcp).unwrap(), Some(Event::Rtcp { stream: 0, payload }) if payload == Bytes::from_static(b"def"))
	);
}

#[test]
fn negotiated_channels_preserve_sdp_indices_and_ignore_parity() {
	let sdp = b"v=0\nm=audio 0 RTP/AVP 0\n\
		m=video 0 RTP/AVP 96\na=rtpmap:96 H264/90000\na=control:v\n\
		m=audio 0 RTP/AVP 97\na=rtpmap:97 opus/48000/2\na=control:a\n";
	let (mut s, description) = described("rtsp://camera/live", "", sdp);
	assert_eq!(description.streams[0].track(), None);
	for (stream, pair) in [(1, "7-8"), (2, "1-2")] {
		assert!(sent(&mut s, Instant::ZERO).starts_with("SETUP "));
		let headers = format!("Session: sid\r\nTransport: RTP/AVP/TCP;interleaved={pair}\r\n");
		let reply = response(stream as u32 + 1, &headers, &[]);
		assert_eq!(
			feed(&mut s, Instant::ZERO, &reply),
			Ok(Some(Event::Setup {
				stream,
				track: description.streams[stream].track().unwrap()
			}))
		);
	}
	for (channel, stream, media) in [(8, 1, false), (1, 2, true), (7, 1, true), (2, 2, false)] {
		let payload = Bytes::from_static(b"x");
		let expected = if media {
			Event::Rtp { stream, payload }
		} else {
			Event::Rtcp { stream, payload }
		};
		assert_eq!(
			feed(&mut s, Instant::ZERO, &[b'$', channel, 0, 1, b'x']),
			Ok(Some(expected))
		);
	}
}

#[test]
fn session_clock_clamps_backward_steps() {
	let mut s = streaming("sid");
	let future = ms(100_000);
	assert!(matches!(feed(&mut s, future, FRAME), Ok(Some(Event::Rtp { .. }))));
	assert_eq!(s.deadline(), Some(future));
	// A stale transmit time must still send the overdue keepalive.
	assert!(sent(&mut s, Instant::ZERO).starts_with("OPTIONS "));
	// No request is available, but time still advances while awaiting the reply.
	assert_eq!(s.transmit(ms(150_000)), Ok(None));
	assert_eq!(feed(&mut s, Instant::ZERO, &response(4, "", &[])), Ok(None));
	assert_eq!(s.deadline(), Some(ms(150_000)));
	assert!(sent(&mut s, Instant::ZERO).starts_with("OPTIONS "));
	assert_eq!(feed(&mut s, Instant::ZERO, &response(5, "", &[])), Ok(None));
	assert_eq!(s.deadline().unwrap().as_elapsed(), Duration::from_secs(180));
}

#[test]
fn digest_rfc_2617_legacy() {
	let c = crate::api::challenge(r#"Digest realm="testrealm@host.com", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093""#)
		.unwrap();
	let credentials = Credentials::new("Mufasa", "Circle Of Life", "0a4f113b").unwrap();
	let header = credentials.authorization(&c, "GET", "/dir/index.html", 1);
	assert!(
		header.contains("response=\"670fd8c2df070c60b045671b8b24ff02\""),
		"legacy digest mismatch"
	);
}

#[test]
fn digest_rfc_7616_sha256() {
	let c = crate::api::challenge(
		r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=SHA-256, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
	).unwrap();
	let credentials = Credentials::new(
		"Mufasa",
		"Circle of Life",
		"f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
	)
	.unwrap();
	let header = credentials.authorization(&c, "GET", "/dir/index.html", 1);
	assert!(
		header.contains("response=\"753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1\""),
		"SHA-256 digest mismatch"
	);
}

#[test]
fn digest_rfc_7616_md5() {
	let c = crate::api::challenge(
		r#"Digest realm="http-auth@example.org", qop="auth, auth-int", algorithm=MD5, nonce="7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v", opaque="FQhe/qaU925kfnzjCev0ciny7QMkPqMAFRtzCUYo5tdS""#,
	).unwrap();
	let credentials = Credentials::new(
		"Mufasa",
		"Circle of Life",
		"f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ",
	)
	.unwrap();
	let header = credentials.authorization(&c, "GET", "/dir/index.html", 1);
	assert!(
		header.contains("response=\"8ca523f5e9506fed4657c9700eebdbec\""),
		"MD5 digest mismatch"
	);
}

#[test]
fn digest_uses_one_exact_header_buffer() {
	let credentials = Credentials::new("a\"b", "password", "x\\\"é").unwrap();
	for algorithm in ["MD5", "SHA-256", "MD5-sess", "SHA-256-sess"] {
		for qop in ["", ", qop=auth"] {
			for opaque in ["", r#", opaque="a\"b\\c""#] {
				let challenge = format!(r#"Digest realm="r", nonce="n", algorithm={algorithm}{qop}{opaque}"#);
				let c = crate::api::challenge(&challenge).unwrap();
				let header = credentials.authorization(&c, "GET", "/stream", u32::MAX);
				assert_eq!(header.capacity(), header.len());
				assert!(header.starts_with(r#"Digest username="a\"b""#), "bad username escaping");
				assert_eq!(header.contains(", qop=auth, nc=ffffffff"), !qop.is_empty());
				assert_eq!(header.contains(r#", cnonce="x\\\"é""#), c.auth || c.sess);
				assert!(header.ends_with(opaque), "bad opaque escaping");
			}
		}
	}
}

#[test]
fn errors_do_not_echo_secrets() {
	let secret = "pw?token=secret";
	let error = match Session::new(&format!("http://camera/live?token={secret}"), None) {
		Ok(_) => panic!("invalid URL accepted"),
		Err(error) => error,
	};
	assert!(!error.to_string().contains(secret));
	assert!(!format!("{error:?}").contains(secret));
	let credentials = Credentials::new("user", secret, "cnonce").unwrap();
	assert!(format!("{credentials:?}") == "Credentials([redacted])");
}

#[test]
fn unsupported_media_remains_visible_and_is_not_setup() {
	let body = b"v=0\r\nm=audio 0 RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\n";
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let response = response(1, "", body);
	let mut input = response.as_slice();
	let event = s.receive(Instant::ZERO, &mut input).unwrap();
	assert!(
		matches!(event, Some(Event::Described(Description { streams, .. })) if streams.len() == 1 && matches!(streams[0].codec(), Codec::Unsupported))
	);
	assert!(s.transmit(Instant::ZERO).unwrap().is_none());
}

#[test]
fn finish_rejects_unanswered_request() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO).unwrap();
	assert!(matches!(s.finish(), Err(Error::Header)));
}

#[test]
fn basic_and_digest_challenges_retry_with_redacted_auth() {
	let credentials = Credentials::new("Mufasa", "Circle Of Life", "client-nonce").unwrap();
	let mut s = Session::new("rtsp://camera/live", Some(credentials)).unwrap();
	let _ = s.transmit(Instant::ZERO).unwrap();
	let challenge = b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: Basic realm=legacy\r\nWWW-Authenticate: Digest realm=modern, nonce=first, qop=auth\r\n\r\n";
	let mut input = challenge.as_slice();
	assert!(s.receive(Instant::ZERO, &mut input).unwrap().is_none());
	let request = s.transmit(Instant::ZERO).unwrap().unwrap();
	let request = str::from_utf8(&request).unwrap();
	assert!(request.contains("Authorization: Digest"));
	assert!(request.contains("cnonce=\"client-nonce\""), "missing client nonce");
	assert!(!request.contains("Circle Of Life"), "password exposed");

	let stale = b"RTSP/1.0 401 Unauthorized\r\nCSeq: 2\r\nWWW-Authenticate: Digest realm=modern, nonce=second, qop=auth, stale=true\r\n\r\n";
	let mut input = stale.as_slice();
	assert!(s.receive(Instant::ZERO, &mut input).unwrap().is_none());
	let retry = sent(&mut s, Instant::ZERO);
	assert!(retry.contains("nonce=\"second\""));
	assert!(s.receive(Instant::ZERO, &mut b"RTSP/1.0 401 Unauthorized\r\nCSeq: 3\r\nWWW-Authenticate: Digest realm=modern, nonce=third, qop=auth, stale=true\r\n\r\n".as_slice()).is_err());
}

#[test]
fn keepalive_and_teardown_follow_the_session_deadline() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let described = response(1, "Session: sid;timeout=60\r\n", SDP);
	let mut input = described.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let setup = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
		&[],
	);
	let mut input = setup.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let playing = response(3, "Session: sid\r\n", &[]);
	let mut input = playing.as_slice();
	let _ = s.receive(ms(100), &mut input).unwrap();
	assert_eq!(s.deadline(), Some(ms(30_000)));
	assert!(s.transmit(ms(29_999)).unwrap().is_none());
	let options = String::from_utf8(s.transmit(ms(30_100)).unwrap().unwrap().to_vec()).unwrap();
	assert!(options.starts_with("OPTIONS rtsp://camera/live"));
	let keepalive = response(4, "Session: sid\r\n", &[]);
	let mut input = keepalive.as_slice();
	assert!(s.receive(ms(30_100), &mut input).unwrap().is_none());
	assert!(s.teardown().is_ok());
	let teardown = String::from_utf8(s.transmit(ms(30_100)).unwrap().unwrap().to_vec()).unwrap();
	assert!(teardown.starts_with("TEARDOWN rtsp://camera/live"));
	let done = response(5, "Session: sid\r\n", &[]);
	let mut input = done.as_slice();
	assert!(matches!(
		s.receive(ms(30_100), &mut input).unwrap(),
		Some(Event::Closed)
	));
}

#[test]
fn rtp_info_is_resolved_and_exposed() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let described = response(1, "Session: sid\r\n", SDP);
	let mut input = described.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let setup = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
		&[],
	);
	let mut input = setup.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let play = response(3, "Session: sid\r\nRTP-Info: url=trackID=0;seq=7;rtptime=9\r\n", &[]);
	let mut input = play.as_slice();
	let event = s.receive(Instant::ZERO, &mut input).unwrap();
	assert!(
		matches!(event, Some(Event::Playing(info)) if info == vec![Origin { url: "rtsp://camera/live/trackID=0".into(), sequence: Some(7), timestamp: Some(9) }])
	);
}

#[test]
fn malformed_rtp_info_entries_are_ignored() {
	let (mut s, _) = described("rtsp://camera/live", "", SDP);
	let transport = "Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";
	sent(&mut s, Instant::ZERO);
	feed(&mut s, Instant::ZERO, &response(2, transport, &[])).unwrap();
	sent(&mut s, Instant::ZERO);
	let reply = response(
		3,
		"RTP-Info: url=rtsp://admin:pw@cam/live/trackID=0;seq=1,\r\nRTP-Info: url=trackID=0;seq=7\r\n",
		&[],
	);
	assert_eq!(
		feed(&mut s, Instant::ZERO, &reply),
		Ok(Some(Event::Playing(Vec::new())))
	);
}

proptest::proptest! {
	#[test]
	fn hostile_text_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..4096)) {
		if let Ok(text) = std::str::from_utf8(&bytes) {
			let _ = crate::api::challenge(text);
			let _ = Description::parse("rtsp://camera/live", text.as_bytes());
		}
	}
}

#[test]
fn transport_vendor_parameters_and_query_controls_are_preserved() {
	let body = b"v=0\r\na=control:*\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\n";
	let mut s = Session::new("rtsp://camera/cam/realmonitor?channel=1&subtype=1", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let described = response(
		1,
		"Content-Base: rtsp://camera/cam/realmonitor?channel=1&subtype=1\r\n",
		body,
	);
	let mut input = described.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let setup = String::from_utf8(s.transmit(Instant::ZERO).unwrap().unwrap().to_vec()).unwrap();
	assert!(setup.starts_with("SETUP rtsp://camera/cam/realmonitor?channel=1&subtype=1/trackID=0"));
	let setup_response = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1;ssrc=4cacc3d1;mode=\"play\";source=192.0.2.1;\r\n",
		&[],
	);
	let mut input = setup_response.as_slice();
	assert!(matches!(
		s.receive(Instant::ZERO, &mut input).unwrap(),
		Some(Event::Setup { .. })
	));
}

#[test]
fn malformed_header_and_sdp_never_echo_body_secrets() {
	let secret = "header-secret";
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let input = format!("RTSP/1.0 200 OK\r\nCSeq: 1\r\nX-Leak: {secret}\r\n\r\n").into_bytes();
	let error = s.receive(Instant::ZERO, &mut input.as_slice()).unwrap_err();
	assert!(!error.to_string().contains(secret));
	assert!(!format!("{error:?}").contains(secret));
	let body_secret = "sdp-secret";
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let body = format!("v=0\r\na=bad:{body_secret}\r\n");
	let response = response(1, "", body.as_bytes());
	let mut input = response.as_slice();
	let error = s.receive(Instant::ZERO, &mut input).unwrap_err();
	assert!(!error.to_string().contains(body_secret));
	assert!(!format!("{error:?}").contains(body_secret));
}

#[test]
fn malformed_vendor_media_does_not_hide_valid_stream() {
	let body = b"v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:video\r\nm=application/TP-LINK 0 RTP/AVP smart/1/90000\r\na=control:metadata\r\n";
	let description = Description::parse("rtsp://camera/live", body).unwrap();
	assert_eq!(description.streams.len(), 2);
	assert!(matches!(description.streams[1].codec(), Codec::Unsupported));
}

#[test]
fn absolute_controls_pin_to_the_connection_authority() {
	let body = b"v=0\r\na=control:rtsp://attacker.example/live\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:rtsp://camera:554/live/trackID=0\r\n";
	let description = Description::parse("rtsp://camera/live", body).unwrap();
	assert_eq!(description.control, "rtsp://camera/live");
	assert_eq!(description.streams[0].control(), "rtsp://camera:554/live/trackID=0");
}

#[test]
fn dollar_in_sdp_body_is_not_an_interleaved_frame() {
	let body = b"v=0\r\ns=Lobby $1 cam\r\na=control:*\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:trackID=0\r\n";
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let response = response(1, "", body);
	let mut input = response.as_slice();
	assert!(matches!(
		s.receive(Instant::ZERO, &mut input).unwrap(),
		Some(Event::Described(_))
	));
}

#[test]
fn refused_keepalive_still_sends_requested_teardown() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let described = response(1, "Session: sid;timeout=60\r\n", SDP);
	let mut input = described.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let setup = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
		&[],
	);
	let mut input = setup.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(Instant::ZERO);
	let playing = response(3, "Session: sid\r\n", &[]);
	let mut input = playing.as_slice();
	let _ = s.receive(Instant::ZERO, &mut input).unwrap();
	let _ = s.transmit(LATER);
	s.teardown().unwrap();
	let mut input = response(4, "", &[]).into_iter().collect::<Vec<_>>();
	let text = String::from_utf8_lossy(&input).replace("200 OK", "405 Method Not Allowed");
	input = text.into_bytes();
	let _ = s.receive(LATER, &mut input.as_slice()).unwrap();
	let request = s.transmit(LATER).unwrap().unwrap();
	assert!(String::from_utf8(request.to_vec()).unwrap().starts_with("TEARDOWN"));
}

proptest::proptest! {
	#[test]
	fn full_session_accepts_arbitrary_response_splits(splits in proptest::collection::vec(1usize..128, 1..64)) {
		let mut session = Session::new("rtsp://camera/live", None).unwrap();
		let _ = session.transmit(Instant::ZERO).unwrap();
		let wire = [
			response(1, "Session: sid;timeout=60\r\n", SDP),
			response(2, "Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n", &[]),
			response(3, "Session: sid\r\n", &[]),
			b"$\x00\x00\x03abc".to_vec(),
		].concat();
		let mut offset = 0;
		let mut which = 0;
		while offset < wire.len() {
			let end = (offset + splits[which % splits.len()]).min(wire.len());
			let mut input = &wire[offset..end];
			while !input.is_empty() {
				let event = session.receive(Instant::ZERO, &mut input).unwrap();
				if event.is_some() { let _ = session.transmit(Instant::ZERO).unwrap(); }
			}
			offset = end;
			which += 1;
		}
		session.finish().unwrap();
	}
}

const FRAME: &[u8] = b"$\x00\x00\x03abc";
const LATER: Instant = ms(31_000);

#[test]
fn frame_spliced_anywhere_in_a_head_is_split_out() {
	// The text `$` signs, one of them doubled, must stay part of the header.
	let head = b"RTSP/1.0 200 OK\r\nCSeq: 4\r\nPublic: OPTIONS, $5, $$, SETUP\r\nSession: sid\r\n\r\n";
	for at in 0..head.len() {
		let wire = [&head[..at], FRAME, FRAME, &head[at..]].concat();
		for size in [1, 3, wire.len()] {
			let mut s = streaming("sid");
			assert!(sent(&mut s, LATER).starts_with("OPTIONS "));
			let mut frames = 0;
			for mut input in wire.chunks(size) {
				while !input.is_empty() {
					match s.receive(LATER, &mut input).unwrap() {
						Some(Event::Rtp { stream: 0, payload }) if payload == b"abc"[..] => frames += 1,
						None => {}
						event => panic!("{event:?} at {at}"),
					}
				}
			}
			assert_eq!(frames, 2, "at {at}");
			// Both `finish` and the next deadline show that the reply was consumed.
			assert_eq!(s.deadline(), Some(ms(61_000)));
			s.finish().unwrap();
		}
	}
}

#[test]
fn unnegotiated_channel_inside_a_head_is_rejected() {
	let mut s = streaming("sid");
	sent(&mut s, LATER);
	let wire = b"RTSP/1.0 200 OK\r\nCSeq: 4\r\nPublic: OPT$\x02\x00\x03abcIONS\r\n\r\n";
	assert_eq!(feed(&mut s, LATER, wire), Err(Error::Header));
}

#[test]
fn response_body_is_opaque_to_interleaving() {
	for body in [&b"costs $5, ends in $x"[..], b"$", b"a$\x00\x00\x03abc", FRAME] {
		for size in [1, 1000] {
			let mut s = streaming("sid");
			sent(&mut s, LATER);
			let wire = [response(4, "", body), FRAME.to_vec()].concat();
			let mut events = Vec::new();
			for mut input in wire.chunks(size) {
				while !input.is_empty() {
					events.extend(s.receive(LATER, &mut input).unwrap());
				}
			}
			assert_eq!(
				events,
				[Event::Rtp {
					stream: 0,
					payload: Bytes::from_static(b"abc")
				}]
			);
			s.finish().unwrap();
		}
	}
}

#[test]
fn blank_lines_between_messages_are_skipped() {
	let mut s = Session::new("rtsp://camera/live", None).unwrap();
	sent(&mut s, Instant::ZERO);
	let wire = [b"\r\n\r\n".to_vec(), response(1, "", SDP)].concat();
	assert!(matches!(
		feed(&mut s, Instant::ZERO, &wire),
		Ok(Some(Event::Described(_)))
	));

	let mut s = streaming("sid");
	let wire = [b"\r\n", FRAME].concat();
	assert!(matches!(
		feed(&mut s, Instant::ZERO, &wire),
		Ok(Some(Event::Rtp { .. }))
	));
	assert_eq!(feed(&mut s, Instant::ZERO, b"\r\n"), Ok(None));
	s.finish().unwrap();
}

#[test]
fn first_supported_payload_type_wins() {
	let sdp = b"v=0\r\n\
		m=audio 0 RTP/AVP 96 97 98\r\na=control:a\r\n\
		a=rtpmap:96 telephone-event/48000\r\na=fmtp:96 0-15\r\n\
		a=rtpmap:97 opus/48000/2\r\na=fmtp:97 useinbandfec=1\r\n\
		a=rtpmap:98 opus/48000/2\r\n\
		m=video 0 RTP/AVP 99 100\r\na=control:v\r\n\
		a=rtpmap:99 rtx/90000\r\na=fmtp:99 apt=100\r\na=rtpmap:100 H264/90000\r\n\
		m=audio 0 RTP/AVP 8 0\r\na=control:p\r\n";
	let (mut s, description) = described("rtsp://camera/live", "", sdp);
	let [audio, video, pcm] = &description.streams[..] else {
		panic!("{description:?}")
	};
	assert_eq!((audio.payload_type(), audio.fmtp()), (97, "useinbandfec=1"));
	assert!(matches!(audio.codec(), Codec::Opus { fec: true, .. }));
	assert_eq!((video.payload_type(), video.fmtp()), (100, ""));
	assert!(matches!(video.codec(), Codec::H264 { .. }));
	assert_eq!((pcm.payload_type(), pcm.encoding()), (8, "PCMA"));
	assert_eq!(pcm.codec(), &Codec::Unsupported);
	assert!(sent(&mut s, Instant::ZERO).starts_with("SETUP rtsp://camera/live/a "));
}

#[test]
fn asterisk_media_control_inherits_the_base() {
	let sdp = b"v=0\r\na=control:session\r\nm=video 0 RTP/AVP 96\r\na=control:*\r\na=rtpmap:96 H264/90000\r\n";
	let (mut s, description) = described("rtsp://camera/live", "Content-Base: rtsp://camera/base/\r\n", sdp);
	assert_eq!(description.control, "rtsp://camera/base/session");
	assert_eq!(description.streams[0].control(), "rtsp://camera/base/");
	assert!(sent(&mut s, Instant::ZERO).starts_with("SETUP rtsp://camera/base/ "));
}

#[test]
fn base_url_falls_back_to_content_location_then_the_request() {
	for (headers, control) in [
		("", "rtsp://camera/live/trackID=0"),
		(
			"Content-Location: rtsp://camera/loc/\r\n",
			"rtsp://camera/loc/trackID=0",
		),
		("Content-Location: /loc/\r\n", "rtsp://camera/loc/trackID=0"),
		("Content-Location:\r\n", "rtsp://camera/live/trackID=0"),
		(
			"Content-Location: http://camera/loc/\r\n",
			"rtsp://camera/live/trackID=0",
		),
		(
			"Content-Location: rtsp://camera/loc/\r\nContent-Base: rtsp://camera/base/\r\n",
			"rtsp://camera/base/trackID=0",
		),
		// Neither header can move the session, or its credentials, to another host.
		(
			"Content-Location: rtsp://attacker/loc/\r\n",
			"rtsp://camera/loc/trackID=0",
		),
		("Content-Location: loc/\r\n", "rtsp://camera/loc/trackID=0"),
		("Content-Location: //attacker/loc/\r\n", "rtsp://camera/live/trackID=0"),
		(
			"Content-Base: rtsp://attacker/base/\r\n",
			"rtsp://camera/base/trackID=0",
		),
	] {
		let (_, description) = described("rtsp://camera/live", headers, SDP);
		assert_eq!(description.streams[0].control(), control, "{headers}");
	}
}

#[test]
fn a_stream_that_cannot_be_set_up_spares_the_others() {
	for bad in [
		"m=application 0 RTP/AVP 107\r\na=control:x\r\n",
		"m=application 0 RTP/AVP 107\r\na=rtpmap:107\r\na=control:x\r\na=control:y\r\n",
		"m=application 0 RTP/AVP 107\r\na=rtpmap:107 vnd.onvif.metadata\r\na=control:mailto:x\r\n",
		"m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/16000/1\r\na=control:x\r\n",
		"m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/16000/1\r\na=fmtp:97 config=14x8\r\n",
		"m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/x/1\r\na=fmtp:97 config=1408\r\n",
		"m=audio 0 RTP/AVP 97\r\na=rtpmap:97 opus/48000\r\n",
		"m=video 0 RTP/AVP 97\r\na=rtpmap:97 H264/8000\r\n",
		"m=video 0 RTP/AVP 97\r\na=rtpmap:97 H264/90000\r\na=control://attacker/x\r\n",
	] {
		let sdp = format!("v=0\r\n{bad}m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=control:v\r\n");
		let (mut s, description) = described("rtsp://camera/live", "", sdp.as_bytes());
		assert_eq!(description.streams[0].codec(), &Codec::Unsupported, "{bad}");
		assert!(matches!(description.streams[1].codec(), Codec::H264 { .. }), "{bad}");
		assert!(sent(&mut s, Instant::ZERO).starts_with("SETUP rtsp://camera/live/v "));
	}
}

#[test]
fn malformed_session_structure_is_an_error() {
	for sdp in [
		"",
		"v=0\r\n",
		"v=1\r\nm=audio 0 RTP/AVP 0\r\n",
		"v=0\r\nm=audio 0 RTP/AVP\r\n",
		"v=0\r\nm=audio 0 RTP/AVP 0\r\ngarbage\r\n",
		"v=0\r\nm=audio 0 RTP/AVP 0\r\nv=0\r\n",
		"v=0\r\nm=audio 0 RTP/AVP 0\r\na=x\0y\r\n",
		"v=0\r\na=control:a\r\na=control:b\r\nm=audio 0 RTP/AVP 0\r\n",
	] {
		assert_eq!(
			Description::parse("rtsp://camera/live", sdp.as_bytes()),
			Err(Error::Sdp),
			"{sdp:?}"
		);
	}
}

#[test]
fn parameter_set_hints_are_optional() {
	let (sps, pps) = (Bytes::from_static(b"\x67\x42\x00\x1f"), Bytes::from_static(b"\x68\xce"));
	for (hint, want) in [
		("", (0, 0)),
		(";sprop-parameter-sets=", (0, 0)),
		(";sprop-parameter-sets=,", (0, 0)),
		(";sprop-parameter-sets=Z0IAHw==,aM4=", (1, 1)),
		(";sprop-parameter-sets=Z0IAHw==,aM4=,;", (1, 1)),
		(";sprop-parameter-sets=Z0IAHw==,!!", (1, 0)),
		(";flag;sprop-parameter-sets=Z0IAHw==,CRA=,aM4=", (1, 1)),
	] {
		let sdp = format!(
			"v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1{hint}\r\n"
		);
		let description = Description::parse("rtsp://camera/live", sdp.as_bytes()).unwrap();
		assert_eq!(
			description.streams[0].codec(),
			&Codec::H264 {
				sps: vec![sps.clone(); want.0],
				pps: vec![pps.clone(); want.1]
			},
			"{hint}"
		);
	}
}

/// The Authorization header that answers a 401 with these challenge headers.
fn answer(challenges: &[&str]) -> Result<String, Error> {
	let credentials = Credentials::new("user", "password", "cnonce").unwrap();
	let mut s = Session::new("rtsp://camera/live", Some(credentials)).unwrap();
	sent(&mut s, Instant::ZERO);
	let mut reply = "RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\n".to_string();
	for challenge in challenges {
		reply.push_str(&format!("WWW-Authenticate: {challenge}\r\n"));
	}
	reply.push_str("\r\n");
	feed(&mut s, Instant::ZERO, reply.as_bytes())?;
	let request = sent(&mut s, Instant::ZERO);
	Ok(request.split_once("Authorization: ").unwrap().1.to_string())
}

#[test]
fn unusable_challenges_do_not_hide_a_digest() {
	let digest = r#"Digest realm="r", nonce="n""#;
	for challenges in [
		&["Negotiate", digest][..],
		&["Basic", digest],
		&["Negotiate YWJj==", digest],
		&[r#"Digest realm="r""#, digest],
		&[r#"Digest realm="r", nonce="n", algorithm=SHA-512-256"#, digest],
		&[r#"Digest realm="r", nonce="n","#],
		&[r#"Negotiate, Basic, , Digest realm="r", nonce="n", ,"#],
		&[r#"Digest realm="r", nonce="n", Negotiate"#],
	] {
		let header = answer(challenges).unwrap();
		assert!(
			header.starts_with(r#"Digest username="user", realm="r", nonce="n""#),
			"{challenges:?}"
		);
	}
	assert!(
		answer(&[r#"Negotiate, Basic realm="r","#])
			.unwrap()
			.starts_with("Basic ")
	);
}

#[test]
fn an_offered_digest_never_downgrades_to_basic() {
	let basic = r#"Basic realm="r""#;
	for digest in [
		r#"Digest realm="r", nonce="n", algorithm=SHA-512-256"#,
		r#"Digest realm="r", nonce="n", qop="auth-int""#,
		r#"Digest realm="r""#,
		r#"Digest realm="r", nonce=a b"#,
		"Digest",
	] {
		assert!(matches!(answer(&[basic, digest]), Err(Error::Challenge)));
		assert!(matches!(answer(&[digest, basic]), Err(Error::Challenge)));
		let joined = format!("{basic}, {digest}");
		assert!(matches!(answer(&[&joined]), Err(Error::Challenge)));
	}
	assert!(matches!(answer(&["Basic"]), Err(Error::Challenge)));
	assert!(matches!(answer(&[]), Err(Error::Challenge)));
}

#[test]
fn lone_interleaved_channel_implies_the_next() {
	for (transport, want) in [
		("interleaved=0", Ok((0, 1))),
		("interleaved=4", Ok((4, 5))),
		("interleaved=0-", Err(Error::Transport)),
		("interleaved=0-2", Err(Error::Transport)),
		("interleaved=255", Err(Error::Transport)),
	] {
		let (mut s, description) = described("rtsp://camera/live", "", SDP);
		sent(&mut s, Instant::ZERO);
		let reply = response(
			2,
			&format!("Session: sid\r\nTransport: RTP/AVP/TCP;unicast;{transport}\r\n"),
			&[],
		);
		let setup = want.map(|_| {
			Some(Event::Setup {
				stream: 0,
				track: description.streams[0].track().unwrap(),
			})
		});
		assert_eq!(feed(&mut s, Instant::ZERO, &reply), setup, "{transport}");
		if let Ok((rtp, rtcp)) = want {
			assert!(matches!(
				feed(&mut s, Instant::ZERO, &[b'$', rtp, 0, 1, 7]),
				Ok(Some(Event::Rtp { stream: 0, .. }))
			));
			assert!(matches!(
				feed(&mut s, Instant::ZERO, &[b'$', rtcp, 0, 1, 7]),
				Ok(Some(Event::Rtcp { stream: 0, .. }))
			));
		}
	}
}

#[test]
fn rtp_info_allows_a_trailing_comma() {
	let (mut s, _) = described("rtsp://camera/live", "", SDP);
	let transport = "Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";
	sent(&mut s, Instant::ZERO);
	feed(&mut s, Instant::ZERO, &response(2, transport, &[])).unwrap();
	sent(&mut s, Instant::ZERO);
	let reply = response(3, "RTP-Info: url=trackID=0;seq=7, \r\n", &[]);
	assert_eq!(
		feed(&mut s, Instant::ZERO, &reply),
		Ok(Some(Event::Playing(vec![Origin {
			url: "rtsp://camera/live/trackID=0".into(),
			sequence: Some(7),
			timestamp: None
		}])))
	);
}

#[test]
fn setup_timeout_sets_the_keepalive_deadline() {
	let mut s = streaming("sid;timeout=10");
	let due = ms(5_000);
	assert_eq!(s.deadline(), Some(due));
	assert_eq!(s.transmit(ms(4_999)), Ok(None));
	assert!(sent(&mut s, due).starts_with("OPTIONS "));
}

#[test]
fn session_ids_are_opaque_visible_ascii() {
	let _ = streaming("Vq%2BLLnyY5jxDqJtF;timeout=60");
}

#[test]
fn refused_keepalive_leaves_the_session_streaming() {
	for status in ["403 Forbidden", "454 Session Not Found", "500 Internal Server Error"] {
		let mut s = streaming("sid");
		sent(&mut s, LATER);
		let reply = format!("RTSP/1.0 {status}\r\nCSeq: 4\r\n\r\n");
		assert_eq!(feed(&mut s, ms(40_000), reply.as_bytes()), Ok(None));
		// Timed from the request, so a late refusal cannot outlast the server's timeout.
		assert_eq!(s.deadline(), Some(ms(61_000)));
		assert!(matches!(feed(&mut s, LATER, FRAME), Ok(Some(Event::Rtp { .. }))));
	}
}

#[test]
fn debug_hides_url_queries() {
	let (mut s, description) = described("rtsp://camera/live?token=hunter2", "", SDP);
	assert!(description.streams[0].control().contains("hunter2"));
	let text = format!("{:?} {description:?}", description.streams[0]);
	assert!(
		!text.contains("hunter2") && text.contains("rtsp://camera/[redacted]"),
		"{text}"
	);
	sent(&mut s, Instant::ZERO);
	let reply = response(
		2,
		"Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n",
		&[],
	);
	feed(&mut s, Instant::ZERO, &reply).unwrap();
	sent(&mut s, Instant::ZERO);
	let reply = response(3, "RTP-Info: url=trackID=0;seq=7\r\n", &[]);
	let playing = feed(&mut s, Instant::ZERO, &reply).unwrap();
	let text = format!("{playing:?} {:?}", Event::Described(description));
	assert!(!text.contains("hunter2") && text.contains("[redacted]"), "{text}");
}

#[test]
fn debug_hides_credentials_in_url_paths() {
	let (_, description) = described("rtsp://camera/user=admin&password=hunter2/live.sdp", "", SDP);
	let text = format!("{description:?}");
	assert!(
		!text.contains("hunter2") && text.contains("rtsp://camera/[redacted]"),
		"{text}"
	);
}

#[test]
fn redirected_keepalive_is_an_error() {
	let mut s = streaming("sid");
	sent(&mut s, LATER);
	let reply = b"RTSP/1.0 302 Moved\r\nCSeq: 4\r\nLocation: rtsp://other/\r\n\r\n";
	assert_eq!(feed(&mut s, LATER, reply), Err(Error::Status(302)));
}

#[test]
fn nonce_can_rotate_on_every_refused_keepalive_and_teardown() {
	let credentials = Credentials::new("user", "password", "cnonce").unwrap();
	let mut s = Session::new("rtsp://camera/live", Some(credentials)).unwrap();
	let mut now = Instant::ZERO;
	let refuse = |cseq: u32, status: &str, nonce: u32| {
		format!("RTSP/1.0 {status}\r\nCSeq: {cseq}\r\nWWW-Authenticate: Digest realm=r, nonce=n{nonce}\r\n\r\n")
	};
	sent(&mut s, now);
	feed(&mut s, now, refuse(1, "401 Unauthorized", 0).as_bytes()).unwrap();
	for reply in [
		response(2, "", SDP),
		response(3, "Session: sid\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n", &[]),
		response(4, "", &[]),
	] {
		sent(&mut s, now);
		feed(&mut s, now, &reply).unwrap();
	}
	for round in 1..4 {
		now = s.deadline().unwrap();
		sent(&mut s, now);
		let cseq = 3 + 2 * round;
		assert_eq!(
			feed(&mut s, now, refuse(cseq, "401 Unauthorized", round).as_bytes()),
			Ok(None)
		);
		assert!(sent(&mut s, now).contains(&format!("nonce=\"n{round}\"")));
		assert_eq!(
			feed(&mut s, now, refuse(cseq + 1, "405 Not Allowed", 0).as_bytes()),
			Ok(None)
		);
	}
	s.teardown().unwrap();
	let first = sent(&mut s, now);
	assert!(first.starts_with("TEARDOWN ") && first.contains("nonce=\"n3\""));
	assert_eq!(
		feed(&mut s, now, refuse(11, "401 Unauthorized", 4).as_bytes()),
		Ok(None)
	);
	let retry = sent(&mut s, now);
	assert!(retry.starts_with("TEARDOWN ") && retry.contains("nonce=\"n4\""));
	assert_eq!(feed(&mut s, now, &response(12, "", &[])), Ok(Some(Event::Closed)));
	let mut trailing = FRAME;
	assert_eq!(s.receive(now, &mut trailing), Ok(None));
	assert!(trailing.is_empty());
	assert_eq!(s.transmit(now), Ok(None));
	s.finish().unwrap();
}

#[test]
fn expired_teardown_is_already_closed() {
	let mut s = streaming("sid");
	s.teardown().unwrap();
	let request = sent(&mut s, LATER);
	assert!(request.starts_with("TEARDOWN "));
	let reply = b"RTSP/1.0 454 Session Not Found\r\nCSeq: 4\r\n\r\n";
	assert_eq!(feed(&mut s, LATER, reply), Ok(Some(Event::Closed)));
	s.finish().unwrap();
}

#[test]
fn teardown_failures_are_reported() {
	let mut s = streaming("sid");
	s.teardown().unwrap();
	sent(&mut s, LATER);
	let reply = b"RTSP/1.0 403 Forbidden\r\nCSeq: 4\r\n\r\n";
	assert_eq!(feed(&mut s, LATER, reply), Err(Error::Status(403)));
}

#[test]
fn frames_that_were_never_set_up_are_dropped() {
	let mut s = streaming("sid");
	let wire = [&b"$\x02\x00\x04RTSP$\x00\x00\x00"[..], FRAME].concat();
	assert!(matches!(
		feed(&mut s, Instant::ZERO, &wire),
		Ok(Some(Event::Rtp { .. }))
	));
	s.finish().unwrap();
}

#[test]
fn unfinished_head_is_bounded() {
	for fill in *b"$x" {
		let mut s = streaming("sid");
		sent(&mut s, LATER);
		let wire = [b"RTSP/1.0 200 ", &[fill; 1 << 17][..]].concat();
		assert_eq!(feed(&mut s, LATER, &wire), Err(Error::Limit));
	}
}

#[test]
fn rtp_info_may_repeat() {
	let (mut s, _) = described("rtsp://camera/live", "", SDP);
	let transport = "Session: sid\r\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1\r\n";
	sent(&mut s, Instant::ZERO);
	feed(&mut s, Instant::ZERO, &response(2, transport, &[])).unwrap();
	sent(&mut s, Instant::ZERO);
	let reply = response(3, "RTP-Info: url=a;seq=1\r\nRTP-Info: url=b;seq=2\r\n", &[]);
	let Ok(Some(Event::Playing(info))) = feed(&mut s, Instant::ZERO, &reply) else {
		panic!()
	};
	assert_eq!(
		info.iter().map(|o| (&o.url[19..], o.sequence)).collect::<Vec<_>>(),
		[("a", Some(1)), ("b", Some(2))]
	);
}

#[test]
fn relative_content_location_replaces_the_last_segment() {
	for (url, control) in [
		(
			"rtsp://camera/live/session.sdp?a=/b",
			"rtsp://camera/live/tracks/trackID=0",
		),
		("rtsp://camera/live/", "rtsp://camera/live/tracks/trackID=0"),
		("rtsp://camera", "rtsp://camera/tracks/trackID=0"),
	] {
		let (_, description) = described(url, "Content-Location: tracks/\r\n", SDP);
		assert_eq!(description.streams[0].control(), control, "{url}");
	}
}

#[test]
fn too_many_parameter_sets_is_an_error() {
	for (count, ok) in [(128, true), (129, false)] {
		let list = vec!["aM4="; count].join(",");
		let sdp = format!(
			"v=0\r\nm=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 sprop-parameter-sets={list}\r\n"
		);
		let result = Description::parse("rtsp://camera/live", sdp.as_bytes());
		assert_eq!(result.is_ok(), ok);
		assert!(ok || result == Err(Error::Limit));
	}
}

#[test]
fn h265_and_aac_parameters_are_extracted() {
	let sdp = b"v=0\r\nm=video 0 RTP/AVP 96\r\na=control:v\r\na=rtpmap:96 H265/90000\r\n\
		a=fmtp:96 sprop-vps=QAEM;sprop-sps=QgEB;sprop-pps=RAHA\r\n\
		m=audio 0 RTP/AVP 97\r\na=control:a\r\na=rtpmap:97 mpeg4-generic/16000/1\r\n\
		a=fmtp:97 streamtype=5;mode=AAC-hbr;config=1408;sizeLength=13\r\n";
	let description = Description::parse("rtsp://camera/live", sdp).unwrap();
	assert_eq!(
		description.streams[0].codec(),
		&Codec::H265 {
			vps: vec![Bytes::from_static(b"\x40\x01\x0c")],
			sps: vec![Bytes::from_static(b"\x42\x01\x01")],
			pps: vec![Bytes::from_static(b"\x44\x01\xc0")],
		}
	);
	assert_eq!(
		description.streams[1].codec(),
		&Codec::Aac(Bytes::from_static(b"\x14\x08"))
	);
}

/// Everything a caller can observe while feeding `wire` in reads of the given sizes.
fn observe(mut s: Session, wire: &[u8], sizes: &[usize]) -> (Vec<Event>, Vec<Bytes>, Result<(), Error>) {
	let (mut events, mut requests) = (Vec::new(), Vec::new());
	let mut sizes = sizes.iter().cycle();
	let mut rest = wire;
	while !rest.is_empty() {
		let (mut input, tail) = rest.split_at(rest.len().min(*sizes.next().unwrap()));
		rest = tail;
		while !input.is_empty() {
			match s.transmit(LATER) {
				Ok(request) => requests.extend(request),
				Err(e) => return (events, requests, Err(e)),
			}
			let before = input.len();
			match s.receive(LATER, &mut input) {
				Ok(event) => events.extend(event),
				Err(e) => {
					// An error is final.
					assert_eq!(s.receive(LATER, &mut input), Err(Error::State));
					return (events, requests, Err(e));
				}
			}
			assert!(input.len() < before);
		}
	}
	(events, requests, s.finish())
}

/// Whether to start from `streaming`, and replies numbered to match. Most are the one
/// reply that every phase accepts, so a sequence often gets past the first few.
fn hostile() -> impl Strategy<Value = (bool, Vec<u8>)> {
	let reply = (
		prop_oneof![
			1 => Just(""),
			1 => Just("Session: sid;timeout=1\r\n"),
			12 => Just("Session: sid\r\nTransport: RTP/AVP/TCP;interleaved=0-1\r\n"),
			1 => Just("Session: sid\r\nTransport: RTP/AVP/TCP;interleaved=36\r\n"),
			1 => Just("WWW-Authenticate: Digest realm=r, nonce=n, stale=true\r\n"),
			1 => Just("RTP-Info: url=x;seq=1,\r\nPublic: $5 $$\r\n"),
		],
		prop_oneof![12 => Just(SDP), 1 => Just(&b""[..]), 1 => Just(FRAME), 1 => Just(&b"$5$x"[..])],
		prop_oneof![20 => Just("200 OK"), 1 => Just("401 No"), 1 => Just("454 Gone"), 1 => Just("100 Wait")],
	)
		.prop_map(|(headers, body, status)| {
			let text = response(0, headers, body);
			let line = format!("RTSP/1.0 {status}");
			[line.as_bytes(), &text["RTSP/1.0 200 OK".len()..]].concat()
		});
	let frame = (any::<u8>(), proptest::collection::vec(any::<u8>(), 0..8))
		.prop_map(|(channel, payload)| [&[b'$', channel % 3, 0, payload.len() as u8][..], &payload].concat());
	let noise = prop_oneof![
		proptest::collection::vec(any::<u8>(), 0..8),
		Just(b"\r\n".to_vec()),
		Just(b"$".to_vec()),
	];
	// Splice each noise item or frame somewhere inside the reply that it follows.
	// Numbering replies from either starting point keeps most sequences moving.
	let parts = proptest::collection::vec(
		(
			reply,
			proptest::option::weighted(0.5, (prop_oneof![4 => frame, 1 => noise], any::<prop::sample::Index>())),
		),
		0..8,
	);
	(any::<bool>(), parts).prop_map(|(playing, parts)| {
		let first = if playing { 4 } else { 1 };
		let mut wire = Vec::new();
		for (cseq, (reply, splice)) in (first..).zip(parts) {
			let start = wire.len();
			let text = String::from_utf8(reply).unwrap();
			wire.extend(text.replacen("CSeq: 0", &format!("CSeq: {cseq}"), 1).into_bytes());
			if let Some((bytes, at)) = splice {
				let at = start + at.index(wire.len() - start + 1);
				wire.splice(at..at, bytes);
			}
		}
		(playing, wire)
	})
}

proptest::proptest! {
	#[test]
	fn hostile_streams_are_read_the_same_however_they_split(
		(playing, wire) in prop_oneof![hostile(), (any::<bool>(), proptest::collection::vec(any::<u8>(), 0..512))],
		sizes in proptest::collection::vec(1usize..64, 1..16),
	) {
		let session = || if playing {
			streaming("sid")
		} else {
			Session::new("rtsp://camera/live", Some(Credentials::new("u", "p", "c").unwrap())).unwrap()
		};
		prop_assert_eq!(observe(session(), &wire, &sizes), observe(session(), &wire, &[usize::MAX]));
	}
}

// Run the same two passes as Session for the RFC examples, whose method is HTTP GET.
impl Credentials {
	fn authorization(&self, c: &api::Challenge, method: &str, uri: &str, nc: u32) -> String {
		let write = |out: &mut [u8], scratch: &mut [u8]| {
			api::header_value(
				c.clone(),
				self.login(),
				method.as_bytes(),
				uri.as_bytes(),
				nc,
				out,
				scratch,
			)
			.unwrap()
		};
		let (size, workspace) = write(&mut [], &mut []);
		let mut output = vec![0; size];
		assert_eq!(write(&mut output, &mut vec![0; workspace]), (size, workspace));
		String::from_utf8(output).unwrap()
	}
}

fn digest<const N: usize>(data: &[u8]) -> [u8; N] {
	let mut message = data.to_vec();
	message.resize((data.len() + 9).div_ceil(64) * 64, 0x55);
	let mut raw = [0; N];
	api::digest(&mut message, data.len(), N == 32, &mut raw).unwrap();
	raw
}

#[test]
fn published_hash_vectors() {
	// RFC 1321 appendix A.5 and FIPS 180-4 / NIST SHA-256 example.
	assert_eq!(
		digest::<16>(b"abc"),
		[
			0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1, 0x7f, 0x72
		]
	);
	assert_eq!(
		digest::<32>(b"abc"),
		[
			0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23, 0xb0, 0x03,
			0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad
		]
	);
}

proptest! {
	#[test]
	fn native_credentials_match_rust_oracles(data in proptest::collection::vec(any::<u8>(),0..512)) {
		use base64::{Engine as _,engine::general_purpose::{STANDARD,STANDARD_NO_PAD}};
		use md5::{Digest,Md5};
		use sha2::Sha256;
		prop_assert_eq!(digest::<16>(&data), <[u8;16]>::from(Md5::digest(&data)));
		prop_assert_eq!(digest::<32>(&data), <[u8;32]>::from(Sha256::digest(&data)));
		let padded = STANDARD.encode(&data);
		let mut encoded = vec![0;padded.len()];
		api::encode(&data, &mut encoded).unwrap();
		prop_assert_eq!(encoded, padded.as_bytes());
		for bytes in [padded.as_bytes(), padded.trim_end_matches('=').as_bytes(), &data] {
			let oracle = if bytes.ends_with(b"=") { STANDARD } else { STANDARD_NO_PAD };
			prop_assert_eq!(api::decode(bytes).unwrap(), oracle.decode(bytes).ok());
		}
	}
}

#[test]
fn session_short_buffers_do_not_commit_sequence_or_nonce() {
	let mut driver = api::Driver::new("rtsp://camera/live", true).unwrap();
	let credentials = Credentials::new("name", "pw", "cnonce").unwrap();
	let login = Some(credentials.login());
	let (n, _) = driver.request(0, login, &mut [], &mut []).unwrap().unwrap();
	driver.request(0, login, &mut vec![0; n], &mut []).unwrap();
	let challenge =
		b"RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\nWWW-Authenticate: Digest realm=r, nonce=n, qop=auth\r\n\r\n";
	assert_eq!(driver.receive(0, challenge).unwrap().0, challenge.len());
	let (n, workspace) = driver.request(0, login, &mut [], &mut []).unwrap().unwrap();
	let mut output = vec![0; n];
	let mut scratch = vec![0; workspace];
	assert!(driver.request(0, login, &mut output[..n - 1], &mut scratch).is_err());
	assert!(
		driver
			.request(0, login, &mut output, &mut scratch[..workspace - 1])
			.is_err()
	);
	assert_eq!(
		driver.request(0, login, &mut output, &mut scratch),
		Ok(Some((n, workspace)))
	);
	let text = str::from_utf8(&output).unwrap();
	assert!(text.contains("\r\nCSeq: 2\r\n"));
	assert!(text.contains("qop=auth, nc=00000001,"));
	assert_eq!(driver.request(0, login, &mut [], &mut []), Ok(None));
}

// Retain the old Rust join/hash/quote algorithm as an independent wire oracle.
proptest! {
	#[test]
	fn authorization_matches_rust(
		user in "[a-zA-Z0-9é\\\\\"]{0,30}",
		password in "[ -~]{0,100}",
		cnonce in "[ -~]{1,20}",
		algo in prop::sample::select(vec!["Basic", "MD5", "SHA-256", "MD5-sess", "SHA-256-sess"]),
		auth in any::<bool>(),
		nc in any::<u32>(),
	) {
		use base64::{Engine as _, engine::general_purpose::STANDARD};
		use md5::{Digest, Md5};
		use sha2::Sha256;
		use std::fmt::Write as _;
		let credentials = Credentials::new(&user, &password, &cnonce).unwrap();
		let uri = "rtsp://cam/stream?channel=1";
		let (challenge, expected) = if algo == "Basic" {
			("Basic realm=r".to_owned(), format!("Basic {}",STANDARD.encode(format!("{user}:{password}"))))
		} else {
			let hex = |data: &[u8]| {
				let mut result = String::new();
				for b in data {
					write!(result, "{b:02x}").unwrap();
				}
				result
			};
			let hash = |s: &str| if algo.starts_with("SHA-256") {
				hex(&Sha256::digest(s))
			} else {
				hex(&Md5::digest(s))
			};
			let sess = algo.ends_with("-sess");
			let mut ha1 = hash(&format!("{user}:r:{password}"));
			if sess { ha1 = hash(&format!("{ha1}:n:{cnonce}")); }
			let ha2 = hash(&format!("DESCRIBE:{uri}"));
			let response = if auth {
				hash(&format!("{ha1}:n:{nc:08x}:{cnonce}:auth:{ha2}"))
			} else {
				hash(&format!("{ha1}:n:{ha2}"))
			};
			let qop = if auth { ", qop=auth" } else { "" };
			let mut header = format!(r#"Digest username={user:?}, realm="r", nonce="n", uri="{uri}", algorithm={algo}, response="{response}""#);
			if auth { write!(&mut header, ", qop=auth, nc={nc:08x}").unwrap(); }
			if auth || sess { write!(&mut header, ", cnonce={cnonce:?}").unwrap(); }
			(format!("Digest realm=r, nonce=n, algorithm={algo}{qop}"), header)
		};
		let c = api::challenge(&challenge).unwrap();
		prop_assert_eq!(credentials.authorization(&c, "DESCRIBE", uri, nc), expected);
	}
}

#[test]
fn session_basic_challenge_writes_the_standard_alphabet_and_padding() {
	let c = api::challenge("Basic realm=camera").unwrap();
	let credentials = Credentials::new("user", "pw", "c").unwrap();
	assert_eq!(
		credentials.authorization(&c, "DESCRIBE", "rtsp://cam/", 1),
		"Basic dXNlcjpwdw=="
	);
}
