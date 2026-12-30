//! Live interop with FFmpeg's WHIP muxer over loopback: its own ICE, SDP and SRTP, and DTLS from
//! GnuTLS. It publishes H.264 and Opus here, and answers a NACK.
//!
//! Ignored, as they need `ffmpeg` on `PATH`; run them with `just interop`, which the Nightly
//! workflow does. That recipe also runs `interop/`, where str0m plays from here.
#![forbid(unsafe_code)]
use kodecs_webrtc::*;
use std::{
	collections::BTreeMap,
	io::{BufRead, BufReader, ErrorKind, Read, Write},
	net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
	num::NonZeroUsize,
	process::{Child, Command, Stdio},
	time::{Duration, Instant},
};

/// How long the peer may take. A hung one fails the test rather than the job.
const TIMEOUT: Duration = Duration::from_secs(15);

struct Ffmpeg(Child);

impl Drop for Ffmpeg {
	fn drop(&mut self) {
		let _ = self.0.kill();
		let _ = self.0.wait();
	}
}

fn publish(url: &str) -> Ffmpeg {
	let child = Command::new("ffmpeg")
		.args(["-hide_banner", "-loglevel", "warning", "-nostdin", "-re"])
		.args(["-f", "lavfi", "-i", "testsrc2=size=640x360:rate=30"])
		.args(["-f", "lavfi", "-i", "sine=sample_rate=48000"])
		.args(["-t", "3", "-c:v", "libx264", "-profile:v", "baseline"])
		.args(["-preset", "ultrafast", "-b:v", "1M", "-g", "30"])
		.args(["-c:a", "libopus", "-ac", "2", "-f", "whip"])
		.arg(url)
		.stdin(Stdio::null())
		.spawn()
		.expect("ffmpeg is on PATH");
	Ffmpeg(child)
}

/// Read one HTTP request, and return its method and body.
fn request(stream: &mut BufReader<TcpStream>) -> (String, String) {
	let mut method = String::new();
	stream.read_line(&mut method).unwrap();
	let mut length = 0;
	loop {
		let mut line = String::new();
		stream.read_line(&mut line).unwrap();
		let Some((name, value)) = line.trim().split_once(':') else {
			break;
		};
		if name.eq_ignore_ascii_case("content-length") {
			length = value.trim().parse().unwrap();
		}
	}
	let mut body = vec![0; length];
	stream.read_exact(&mut body).unwrap();
	let method = method.split(' ').next().unwrap().to_owned();
	(method, String::from_utf8(body).unwrap())
}

/// Take the first format of each section that this crate packetizes, and its RTX.
fn answer(
	offer: &Description,
	socket: &UdpSocket,
	credentials: &IceCredentials,
	identity: &DtlsIdentity,
) -> Description {
	let mut answer = offer.clone();
	answer.ice_lite = true;
	answer.ice_options.clear();
	answer.setup = if offer.setup == Setup::Passive {
		Setup::Active
	} else {
		Setup::Passive
	};
	answer.username_fragment = credentials.username_fragment().into();
	answer.password = credentials.password().into();
	answer.fingerprint = identity.fingerprint();
	answer.candidates = vec![HostCandidate {
		address: socket.local_addr().unwrap().try_into().unwrap(),
		priority: 2130706431,
	}];
	answer.end_of_candidates = true;
	for media in &mut answer.media {
		media.direction = Direction::RecvOnly;
		media.extensions.clear();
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

/// One section's packets by unwrapped sequence number.
#[derive(Default)]
struct Track {
	packets: BTreeMap<u64, (Header, Vec<u8>)>,
	/// The latest sequence number, retransmissions aside.
	latest: Option<u16>,
}

impl Track {
	fn insert(&mut self, header: Header, sequence: u16, payload: &[u8]) {
		// Wide enough for a few seconds, so only the nearest guess is needed.
		let last = self.packets.last_key_value().map_or(1 << 32, |(last, _)| *last);
		let step = sequence.wrapping_sub(last as u16) as i16;
		let index = if self.packets.is_empty() {
			(1 << 32) | u64::from(sequence)
		} else {
			last.checked_add_signed(step.into()).unwrap()
		};
		self.packets.insert(index, (header, payload.to_vec()));
	}

	/// Every frame, reassembled. A gap fails.
	fn frames(&self, codec: Codec) -> Vec<Vec<bytes::Bytes>> {
		let mut frames = Vec::new();
		let mut frame = Vec::new();
		for (header, data) in self.packets.values() {
			frame.push(Payload {
				sequence: header.sequence,
				timestamp: header.timestamp,
				marker: header.marker,
				data,
			});
			if codec == Codec::Opus || header.marker {
				frames.push(depacketize(codec, &frame, NonZeroUsize::new(1 << 20).unwrap()).unwrap());
				frame.clear();
			}
		}
		frames
	}
}

fn poll(session: &mut Session, socket: &UdpSocket, now: Duration) -> Result<(), SessionError> {
	let mut out = [0; 1500];
	while let Some(transmit) = session.poll_transmit(now, &mut out)? {
		socket.send_to(&out[..transmit.len], transmit.remote).unwrap();
	}
	Ok(())
}

/// FFmpeg waits for the handshake here. When it starts one instead (`-whip_flags dtls_active`) it
/// answers no connectivity check, so the agent sends it nothing.
#[test]
#[ignore = "requires ffmpeg with the WHIP muxer"]
fn receives_from_ffmpeg() {
	let http = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
	let ffmpeg = publish(&format!("http://{}/whip", http.local_addr().unwrap()));
	let (stream, _) = http.accept().unwrap();
	stream.set_read_timeout(Some(TIMEOUT)).unwrap();
	let mut stream = BufReader::new(stream);
	let (method, body) = request(&mut stream);
	assert_eq!(method, "POST");
	let offer = parse_offer(&body).unwrap_or_else(|error| panic!("{error}: {body}"));
	assert_eq!(offer.setup, Setup::Passive);

	let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
	let local = socket.local_addr().unwrap();
	let credentials = IceCredentials::from_random([3; 24]);
	let identity = DtlsIdentity::generate().unwrap();
	let answer = answer(&offer, &socket, &credentials, &identity);
	let text = write_answer(&offer, &answer).unwrap();
	write!(
		stream.get_mut(),
		"HTTP/1.1 201 Created\r\nContent-Type: application/sdp\r\nLocation: /whip/1\r\nContent-Length: {}\r\n\r\n{text}",
		text.len()
	)
	.unwrap();

	let peer = IceCredentials::new(&offer.username_fragment, &offer.password).unwrap();
	let ice = IceConfig::new(IceMode::Lite, vec![local], credentials, peer, [4; 32]);
	let config = SessionConfig::new(ice, identity, answer.setup, offer.fingerprint);
	// FFmpeg says goodbye over HTTP.
	http.set_nonblocking(true).unwrap();
	let origin = Instant::now();
	let mut session = Session::new(Duration::ZERO, config).unwrap();

	// Which section each payload type belongs to, and what RTX restores to.
	let mut formats = BTreeMap::new();
	for media in &answer.media {
		for encoding in &media.encodings {
			formats.insert(encoding.payload_type, (media.kind, encoding.associated()));
		}
	}
	let mut tracks = [Track::default(), Track::default()];
	let mut lost = None;
	let mut resent = false;
	let mut dropped = Vec::new();
	let mut nacks = Vec::new();
	loop {
		if let Ok((stream, _)) = http.accept() {
			stream.set_nonblocking(false).unwrap();
			let mut stream = BufReader::new(stream);
			assert_eq!(request(&mut stream).0, "DELETE");
			stream
				.get_mut()
				.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
				.unwrap();
			break;
		}
		let now = origin.elapsed();
		assert!(
			now < TIMEOUT,
			"no goodbye: {session:?}, last dropped {:?}",
			dropped.last()
		);
		match poll(&mut session, &socket, now) {
			// Or over DTLS, which may come first.
			Err(SessionError::Failed(SessionFailure::Closed)) => continue,
			result => result.unwrap(),
		}
		let wait = session.deadline().unwrap().saturating_sub(origin.elapsed());
		socket
			.set_read_timeout(Some(wait.clamp(Duration::from_millis(1), Duration::from_millis(20))))
			.unwrap();
		let mut data = [0; 2000];
		let (len, remote) = match socket.recv_from(&mut data) {
			Ok(received) => received,
			Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
			Err(error) => panic!("{error}"),
		};
		let packet = match session.handle_input(origin.elapsed(), local, remote, &mut data[..len]) {
			Ok(Received::Rtp(packet)) => packet,
			Ok(Received::Dropped(error)) => {
				dropped.push(error);
				continue;
			}
			Ok(_) => continue,
			Err(error) => panic!("{error}: {:?}", session.dtls_error()),
		};
		let (kind, associated) = formats[&packet.header.payload_type];
		let track = &mut tracks[kind as usize];
		if associated.is_some() {
			let (sequence, payload) = rtx_decapsulate(packet.payload).unwrap();
			resent |= lost == Some(sequence);
			let header = Header {
				sequence,
				..packet.header
			};
			track.insert(header, sequence, payload);
			continue;
		}
		let sequence = packet.header.sequence;
		// Pretend one packet from the middle of the stream never came. The next one shows the gap.
		if kind == MediaKind::Video && track.packets.len() == 60 && lost.is_none() {
			lost = Some(sequence);
			continue;
		}
		if let Some(last) = track.latest.filter(|_| kind == MediaKind::Video) {
			let gap = sequence.wrapping_sub(last).wrapping_sub(1);
			if gap < 1000 {
				let lost = (1..=gap).map(|i| Nack {
					pid: last.wrapping_add(i),
					blp: 0,
				});
				let nack = RtcpPacket::GenericNack {
					sender: 1,
					media: packet.header.ssrc,
					lost: lost.collect(),
				};
				nacks.extend((gap > 0).then_some(nack));
			}
		}
		track.latest = Some(sequence);
		track.insert(packet.header, sequence, packet.payload);
		for nack in nacks.drain(..) {
			let mut out = [0; 1500];
			let transmit = session.send_rtcp(origin.elapsed(), &[nack], &mut out).unwrap();
			socket.send_to(&out[..transmit.len], transmit.remote).unwrap();
		}
	}
	drop(ffmpeg);
	assert!(resent, "the NACK for {lost:?} went unanswered");
	let audio = tracks[MediaKind::Audio as usize].frames(Codec::Opus);
	let video = tracks[MediaKind::Video as usize].frames(Codec::H264);
	// Three seconds at 50 and 30 frames a second.
	assert!(audio.len() >= 140, "{} Opus packets", audio.len());
	assert!(video.len() >= 85, "{} pictures", video.len());
	assert!(video[0].iter().any(|nal| nal[0] & 31 == 7), "starts with an SPS");
	println!(
		"{} pictures, {} Opus packets, dropped {dropped:?}",
		video.len(),
		audio.len()
	);
}
