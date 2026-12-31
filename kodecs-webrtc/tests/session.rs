//! Whole sessions over a virtual network: ICE, DTLS and SRTP with loss, reordering and hostile
//! input.
#![forbid(unsafe_code)]
use bytes::Bytes;
use dimpl::{Dtls, DtlsCertificate, Output, ProtocolVersion};
use kodecs_webrtc::*;
use std::{
	collections::BTreeMap,
	net::SocketAddr,
	num::{NonZeroU16, NonZeroUsize},
	sync::{Arc, LazyLock},
	time::{Duration, Instant},
};

const fn ms(n: u64) -> Duration {
	Duration::from_millis(n)
}

/// The server, and then the client.
const PORTS: [u16; 2] = [3478, 40_000];

fn address(side: usize) -> SocketAddr {
	([192, 0, 2, side as u8 + 1], PORTS[side]).into()
}

static IDENTITIES: LazyLock<[DtlsIdentity; 2]> = LazyLock::new(|| [(); 2].map(|()| DtlsIdentity::generate().unwrap()));

fn config(side: usize, setup: Setup) -> SessionConfig {
	let credentials = |seed: usize| IceCredentials::from_random([seed as u8 + 1; 24]);
	let mode = [IceMode::Lite, IceMode::Controlling][side];
	let secret = [side as u8 + 1; 32];
	let ice = IceConfig::new(
		mode,
		vec![address(side)],
		credentials(side),
		credentials(1 - side),
		secret,
	);
	let fingerprint = IDENTITIES[1 - side].fingerprint();
	SessionConfig::new(ice, IDENTITIES[side].clone(), setup, fingerprint)
}

/// How long the numbered datagram takes, or None to lose it.
type Delay = Box<dyn Fn(u64) -> Option<Duration>>;

struct Net {
	now: Duration,
	sessions: [Session; 2],
	/// By arrival: the side it is for, and the contents.
	flight: BTreeMap<(Duration, u64), (usize, Vec<u8>)>,
	count: u64,
	delay: Delay,
	mtu: usize,
	/// Whatever each side received, as clear RTP.
	media: [Vec<Vec<u8>>; 2],
	feedback: [Vec<RtcpPacket>; 2],
	ended: [Option<SessionFailure>; 2],
}

impl Net {
	/// The client starts the handshake when `active`.
	fn new(active: bool, delay: Delay) -> Self {
		let (server, client) = if active {
			(Setup::Passive, Setup::Active)
		} else {
			(Setup::Active, Setup::Passive)
		};
		Self::with([config(0, server), config(1, client)], delay)
	}

	fn with(configs: [SessionConfig; 2], delay: Delay) -> Self {
		// The origin of time is the caller's.
		let now = Duration::from_secs(1000);
		let mtu = configs[0].mtu;
		let mut sessions = configs.map(|config| Session::new(now, config).unwrap());
		sessions[1].add_remote(address(0), 1).unwrap();
		Self {
			now,
			sessions,
			flight: BTreeMap::new(),
			count: 0,
			delay,
			mtu,
			media: [vec![], vec![]],
			feedback: [vec![], vec![]],
			ended: [None; 2],
		}
	}

	fn send(&mut self, from: usize, transmit: Transmit, data: &[u8]) {
		assert_eq!((transmit.local, transmit.remote), (address(from), address(1 - from)));
		self.count += 1;
		if let Some(delay) = (self.delay)(self.count) {
			let data = data[..transmit.len].to_vec();
			self.flight.insert((self.now + delay, self.count), (1 - from, data));
		}
	}

	fn poll(&mut self, side: usize) {
		let mut out = vec![0; self.mtu];
		loop {
			match self.sessions[side].poll_transmit(self.now, &mut out) {
				Ok(None) => return,
				Ok(Some(transmit)) => self.send(side, transmit, &out),
				Err(SessionError::Failed(failure)) => {
					self.ended[side].get_or_insert(failure);
					return;
				}
				Err(error) => panic!("{error}"),
			}
		}
	}

	fn deliver(&mut self, side: usize, mut data: Vec<u8>) {
		let received = self.sessions[side].handle_input(self.now, address(side), address(1 - side), &mut data);
		match received {
			Ok(Received::Rtp(packet)) => {
				let mut out = vec![0; 1500];
				let len = packet.write(&mut out).unwrap();
				out.truncate(len);
				self.media[side].push(out);
			}
			Ok(Received::Rtcp(packets)) => self.feedback[side].extend(packets),
			Ok(Received::Handled | Received::Dropped(_)) => {}
			Err(SessionError::Failed(failure)) => {
				self.ended[side].get_or_insert(failure);
			}
			Err(error) => panic!("{error}"),
		}
		self.poll(side);
	}

	/// Run until `end`, waking only for arrivals and at deadlines.
	fn run(&mut self, time: Duration) {
		let end = self.now + time;
		loop {
			self.poll(0);
			self.poll(1);
			let deadline = self.sessions.iter().filter_map(Session::deadline).min();
			assert!(deadline.is_none_or(|at| at > self.now), "a deadline did nothing");
			let arrival = self.flight.keys().next().map(|key| key.0);
			let Some(next) = deadline.into_iter().chain(arrival).min().filter(|&at| at <= end) else {
				self.now = end;
				return;
			};
			self.now = next;
			while let Some(entry) = self.flight.first_entry().filter(|entry| entry.key().0 <= next) {
				let (side, data) = entry.remove();
				self.deliver(side, data);
			}
		}
	}

	fn states(&self) -> [SessionState; 2] {
		[self.sessions[0].state(), self.sessions[1].state()]
	}
}

fn steady() -> Delay {
	Box::new(|_| Some(ms(10)))
}

const VIDEO: Stream = Stream {
	ssrc: 1,
	payload_type: 96,
	first_sequence: 65534,
};
const RTX: Stream = Stream {
	ssrc: 2,
	payload_type: 97,
	first_sequence: 7,
};

/// Fan out to a viewer, lose a packet, and resend it when asked.
#[test]
fn serves_a_viewer() {
	for active in [true, false] {
		let mut net = Net::new(active, steady());
		let mut ring = SharedRing::new(NonZeroU16::new(8).unwrap()).unwrap();
		let mut viewer = ring.subscribe(VIDEO, RTX, 0).unwrap();
		let mut out = [0; 1200];
		ring.push(CodecPacket {
			payload: Bytes::from_static(b"\x65early"),
			marker: true,
			timestamp: 0,
		})
		.unwrap();
		let early = net.sessions[0].send(net.now, &ring, &mut viewer, 0, &[], &mut out);
		assert_eq!(early, Err(SessionError::Packet(Error::NotReady)));

		net.run(ms(500));
		assert_eq!(net.states(), [SessionState::Connected; 2]);
		let units: Vec<Vec<u8>> = (0..3).map(|i| [&[0x65][..], &[i; 1500]].concat()).collect();
		let packetizer = Packetizer::new(
			Codec::H264,
			NonZeroU16::new(1100).unwrap(),
			NonZeroUsize::new(9999).unwrap(),
		);
		for packet in units.iter().enumerate().flat_map(|(i, unit)| {
			let packets = packetizer.packetize(&[unit], i as u32, false, true);
			packets.unwrap()
		}) {
			ring.push(packet).unwrap();
		}
		let mut sequence = VIDEO.first_sequence;
		while let Some(transmit) = net.sessions[0]
			.send(net.now, &ring, &mut viewer, 0, &[], &mut out)
			.unwrap()
		{
			// Lose the first after the sequence number wraps.
			if sequence != 0 {
				net.send(0, transmit, &out);
			}
			sequence = sequence.wrapping_add(1);
		}
		net.run(ms(50));
		assert_eq!(net.media[1].len(), 6);

		let request = [
			RtcpPacket::ReceiverReport {
				sender: 9,
				reports: vec![],
			},
			RtcpPacket::GenericNack {
				sender: 9,
				media: VIDEO.ssrc,
				lost: vec![Nack { pid: 0, blp: 0 }],
			},
			RtcpPacket::Pli {
				sender: 9,
				media: VIDEO.ssrc,
			},
		];
		let transmit = net.sessions[1].send_rtcp(net.now, &request, &mut out).unwrap();
		net.send(1, transmit, &out);
		net.run(ms(50));
		assert_eq!(net.feedback[0], request);
		let transmit = net.sessions[0]
			.retransmit(net.now, &ring, &mut viewer, 0, 0, &[], &mut out)
			.unwrap();
		net.send(0, transmit.unwrap(), &out);
		net.run(ms(50));

		// Put the frames back together from the media and the retransmission.
		let mut packets: Vec<_> = net.media[1]
			.iter()
			.map(|data| {
				let packet = RtpPacket::parse(data).unwrap();
				let (sequence, data) = if packet.header.ssrc == RTX.ssrc {
					rtx_decapsulate(packet.payload).unwrap()
				} else {
					(packet.header.sequence, packet.payload)
				};
				Payload {
					sequence,
					timestamp: packet.header.timestamp,
					marker: packet.header.marker,
					data,
				}
			})
			.collect();
		packets.sort_by_key(|packet| packet.sequence.wrapping_sub(VIDEO.first_sequence));
		assert_eq!(packets.remove(0).data, b"\x65early");
		for (unit, frame) in units.iter().zip(packets.chunks(2)) {
			let got = depacketize(Codec::H264, frame, NonZeroUsize::new(9999).unwrap()).unwrap();
			assert_eq!(got, [Bytes::copy_from_slice(unit)]);
		}

		// Media the other way, from no ring.
		let header = Header {
			marker: true,
			payload_type: 111,
			sequence: 5,
			timestamp: 6,
			ssrc: 7,
		};
		let packet = RtpPacket::new(header, b"opus");
		let transmit = net.sessions[1].send_rtp(net.now, &packet, &mut out).unwrap();
		net.send(1, transmit, &out);
		net.run(ms(50));
		assert_eq!(RtpPacket::parse(&net.media[0][0]).unwrap(), packet);

		// Consent keeps an idle session alive, and goodbye ends both sides.
		net.run(Duration::from_secs(120));
		assert_eq!(net.states(), [SessionState::Connected; 2]);
		net.sessions[1].close();
		let late = net.sessions[1].send_rtp(net.now, &packet, &mut out);
		assert_eq!(late, Err(SessionError::Packet(Error::NotReady)));
		net.run(ms(50));
		assert_eq!(net.ended, [Some(SessionFailure::Closed); 2]);
		let closed = SessionError::Failed(SessionFailure::Closed);
		assert_eq!(net.sessions[0].poll_transmit(net.now, &mut out), Err(closed));
		assert_eq!(net.sessions[0].send_rtp(net.now, &packet, &mut out), Err(closed));
		assert_eq!(net.sessions[0].add_remote(address(1), 1), Err(closed));
		assert_eq!(net.sessions[0].deadline(), None);
	}
}

/// Whichever datagram is lost, both sides still connect.
#[test]
fn survives_any_one_loss() {
	for active in [true, false] {
		for lost in 1..=20 {
			let mut net = Net::new(active, Box::new(move |n| (n != lost).then_some(ms(20))));
			net.run(Duration::from_secs(5));
			assert_eq!(
				net.states(),
				[SessionState::Connected; 2],
				"active {active}, lost {lost}"
			);
		}
	}
}

/// Loses a fifth of everything, and reorders the rest.
#[test]
fn survives_a_bad_network() {
	for seed in 0..12u64 {
		let delay = move |n: u64| {
			// SplitMix64.
			let mut z = (seed << 32 | n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
			z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
			z ^= z >> 31;
			(!z.is_multiple_of(5)).then(|| ms(5 + (z >> 32) % 60))
		};
		let mut net = Net::new(seed % 2 == 0, Box::new(delay));
		net.run(Duration::from_secs(25));
		assert_eq!(net.states(), [SessionState::Connected; 2], "seed {seed}");
	}
}

/// The identity with a signature of this many bytes, which nobody checks.
fn enlarge(identity: &DtlsIdentity, signature: usize) -> DtlsIdentity {
	/// The header and contents lengths of the element that starts here.
	fn lengths(der: &[u8]) -> (usize, usize) {
		match der[1] {
			0x82 => (4, usize::from(u16::from_be_bytes([der[2], der[3]]))),
			0x81 => (3, der[2].into()),
			short => (2, short.into()),
		}
	}
	let element = |tag, contents: &[u8]| {
		let [high, low] = u16::try_from(contents.len()).unwrap().to_be_bytes();
		[&[tag, 0x82, high, low], contents].concat()
	};
	let body = &identity.certificate()[lengths(identity.certificate()).0..];
	// The signed part, the algorithm, and then the signature.
	let end = (0..2).fold(0, |at, _| {
		let (header, contents) = lengths(&body[at..]);
		at + header + contents
	});
	let body = [&body[..end], &element(3, &vec![0; signature])].concat();
	DtlsIdentity::from_der(&element(0x30, &body), identity.private_key()).unwrap()
}

/// A certificate that fills several datagrams goes out in pieces, each within the MTU.
#[test]
fn splits_a_large_certificate() {
	for active in [true, false] {
		let (server, client) = if active {
			(Setup::Passive, Setup::Active)
		} else {
			(Setup::Active, Setup::Passive)
		};
		let mut configs = [config(0, server), config(1, client)];
		for side in 0..2 {
			configs[side].identity = enlarge(&IDENTITIES[side], 4000);
			configs[1 - side].remote_fingerprint = configs[side].identity.fingerprint();
		}
		// `poll` takes nothing longer than its buffer of one MTU.
		let mut net = Net::with(configs, steady());
		net.run(Duration::from_secs(2));
		assert_eq!(net.states(), [SessionState::Connected; 2]);
	}
}

/// The most that DER's two length bytes hold passes the limit, which ends the session.
#[test]
fn refuses_a_huge_certificate() {
	let plain = enlarge(&IDENTITIES[1], 256).certificate().len() - 256;
	for (size, state) in [
		(1 << 16, SessionState::Connected),
		((1 << 16) + 1, SessionState::Failed(SessionFailure::Dtls)),
	] {
		let mut configs = [config(0, Setup::Passive), config(1, Setup::Active)];
		// The engine queues few datagrams, so these are large.
		configs.iter_mut().for_each(|config| config.mtu = 12_000);
		configs[1].identity = enlarge(&IDENTITIES[1], size - plain);
		assert_eq!(configs[1].identity.certificate().len(), size);
		configs[0].remote_fingerprint = configs[1].identity.fingerprint();
		let mut net = Net::with(configs, steady());
		net.run(Duration::from_secs(5));
		assert_eq!(net.sessions[0].state(), state, "{size}");
	}
}

#[test]
fn refuses_a_strange_certificate() {
	for side in 0..2 {
		for active in [true, false] {
			let (server, client) = if active {
				(Setup::Passive, Setup::Active)
			} else {
				(Setup::Active, Setup::Passive)
			};
			let mut configs = [config(0, server), config(1, client)];
			configs[side].remote_fingerprint[31] ^= 1;
			let mut net = Net::with(configs, steady());
			net.run(Duration::from_secs(2));
			let failed = SessionFailure::Fingerprint;
			assert_eq!(net.sessions[side].state(), SessionState::Failed(failed));
			// Nothing leaves a failed session, media least of all.
			assert_eq!(net.ended[side], Some(failed));
			let mut out = [0; 1200];
			let sent = net.sessions[side].send_rtcp(net.now, &[RtcpPacket::Pli { sender: 1, media: 1 }], &mut out);
			assert_eq!(sent, Err(SessionError::Failed(failed)));
		}
	}
}

#[test]
fn fails_without_consent() {
	let mut net = Net::new(true, steady());
	net.run(ms(500));
	assert_eq!(net.states(), [SessionState::Connected; 2]);
	net.delay = Box::new(|_| None);
	net.run(Duration::from_secs(40));
	assert_eq!(net.ended, [Some(SessionFailure::Ice); 2]);
}

/// A stranger, or a peer that sends garbage, changes nothing.
#[test]
fn drops_garbage() {
	let mut net = Net::new(false, steady());
	for round in 0..60 {
		for side in 0..2 {
			for first in [0u8, 1, 4, 19, 20, 21, 22, 23, 25, 63, 64, 128, 191, 192, 255] {
				for len in [1, 13, 40, 200] {
					let mut data = vec![round; len];
					data[0] = first;
					for remote in [address(1 - side), ([203, 0, 113, 9], 9).into()] {
						let now = net.now;
						let mut data = data.clone();
						match net.sessions[side].handle_input(now, address(side), remote, &mut data) {
							Ok(Received::Dropped(_) | Received::Handled) => {}
							other => panic!("{first} {len}: {other:?}"),
						}
						net.poll(side);
					}
				}
			}
		}
		net.run(ms(10));
	}
	net.run(Duration::from_secs(3));
	assert_eq!(net.states(), [SessionState::Connected; 2]);
}

/// Every kind of DTLS record that a stranger who forges the peer's address can write without keys:
/// each content type, version, epoch and sequence number that matters.
fn forged_records() -> Vec<Vec<u8>> {
	let handshake = |kind: u8, sequence: u8, body: &[u8]| {
		let len = [0, 0, body.len() as u8];
		[&[kind], &len[..], &[0, sequence, 0, 0, 0], &len, body].concat()
	};
	let mut bodies = vec![vec![], vec![0; 40]];
	// Alerts at each level: close_notify, unexpected_message, handshake_failure and internal_error.
	bodies.extend(
		[1, 2]
			.into_iter()
			.flat_map(|level| [0, 10, 40, 80].map(|code| vec![level, code])),
	);
	// HelloRequest, ClientHello, ServerHello, HelloVerifyRequest, Certificate, Finished and KeyUpdate.
	for kind in [0, 1, 2, 3, 11, 20, 24] {
		for sequence in [0, 1, 7, 255] {
			bodies.push(handshake(kind, sequence, &[]));
			bodies.push(handshake(kind, sequence, &[1; 40]));
		}
	}
	// A fragment that claims to be the end of a far larger message.
	bodies.push([&[1, 0xff, 0xff, 0xff, 0, 0, 0xff, 0xff, 0xf0, 0, 0, 0xf][..], &[0; 15]].concat());
	let mut records = vec![];
	for body in &bodies {
		// ChangeCipherSpec, Alert, Handshake, ApplicationData and ACK.
		for content in [20, 21, 22, 23, 26] {
			for version in [[0xfe, 0xfd], [0xfe, 0xff], [0xfe, 0xfc]] {
				for epoch in [0u16, 1, 2, 3, 0xffff] {
					for sequence in [0, 0xffff_ffff_ffffu64] {
						let mut record = vec![content];
						record.extend(version);
						record.extend(epoch.to_be_bytes());
						record.extend(&sequence.to_be_bytes()[2..]);
						record.extend((body.len() as u16).to_be_bytes());
						record.extend(body);
						records.push(record);
					}
				}
			}
		}
	}
	// DTLS 1.3's unified header (RFC 9147 section 4), in each form, over what cannot decrypt.
	records.extend((0x20..0x40).map(|first| [&[first][..], &[7; 60]].concat()));
	records
}

/// Alerts and handshake messages without keys cannot end a connected session. RFC 6347 section
/// 4.1.2.7 and RFC 9147 section 4.5.2 say to drop them, as anyone can forge the peer's address.
#[test]
fn survives_forged_records() {
	for active in [true, false] {
		let mut net = Net::new(active, steady());
		net.run(ms(500));
		assert_eq!(net.states(), [SessionState::Connected; 2]);
		for side in 0..2 {
			for record in forged_records() {
				// From the very path that the peer proved.
				net.deliver(side, record.clone());
				assert_eq!(net.states(), [SessionState::Connected; 2], "{side}: {record:x?}");
			}
		}
		// Keys, sequence numbers and the engine still work.
		net.run(Duration::from_secs(60));
		let mut out = [0; 1200];
		let report = [RtcpPacket::Pli { sender: 1, media: 2 }];
		for side in 0..2 {
			let transmit = net.sessions[side].send_rtcp(net.now, &report, &mut out).unwrap();
			net.send(side, transmit, &out);
		}
		net.run(ms(50));
		assert_eq!(net.feedback, [report.to_vec(), report.to_vec()]);
		net.sessions[1].close();
		net.poll(1);
		// Only DTLS 1.3 has records that start like this. The test below covers 1.2.
		assert!(net.flight.values().any(|(_, data)| (0x20..0x40).contains(&data[0])));
		net.run(ms(50));
		assert_eq!(net.ended, [Some(SessionFailure::Closed); 2]);
	}
}

/// A client that speaks no DTLS 1.3, over an agent of its own.
struct Dtls12Client {
	ice: IceAgent,
	dtls: Dtls,
	connected: bool,
	epoch: Instant,
}

impl Dtls12Client {
	fn new(now: Duration) -> Self {
		let config = config(1, Setup::Active);
		let mut ice = IceAgent::new(now, config.ice).unwrap();
		ice.add_remote(address(0), 1).unwrap();
		let certificate = DtlsCertificate {
			certificate: config.identity.certificate().to_vec(),
			private_key: config.identity.private_key().to_vec(),
		};
		let epoch = Instant::now();
		let mut dtls = Dtls::new_12(Arc::new(dimpl::Config::default()), certificate, epoch);
		dtls.set_active(true);
		Self {
			ice,
			dtls,
			connected: false,
			epoch,
		}
	}

	/// Everything it has to send at `now`, after the start at `ms(0)`.
	fn poll(&mut self, now: Duration) -> Vec<Vec<u8>> {
		let mut out = [0; 2048];
		let mut sent = vec![];
		while let Some(transmit) = self.ice.poll(now, &mut out).unwrap() {
			sent.push(out[..transmit.len].to_vec());
		}
		if self.ice.selected(now).is_some() {
			self.dtls.handle_timeout(self.epoch + now).unwrap();
			loop {
				match self.dtls.poll_output(&mut out) {
					Output::Packet(packet) => sent.push(packet.to_vec()),
					Output::Timeout(_) => break,
					Output::Connected => self.connected = true,
					Output::BufferTooSmall { needed } => panic!("{needed}"),
					_ => {}
				}
			}
		}
		sent
	}

	fn handle(&mut self, now: Duration, data: &[u8]) -> Option<Vec<u8>> {
		if demux(data) == Some(Protocol::Stun) {
			let mut out = [0; 76];
			let reply = self.ice.handle(now, address(1), address(0), data, &mut out).unwrap();
			return reply.map(|len| out[..len].to_vec());
		}
		self.dtls.handle_packet(data).unwrap();
		None
	}
}

/// Run a session and a DTLS 1.2 client over a network without delay.
fn run_dtls12(now: &mut Duration, session: &mut Session, client: &mut Dtls12Client, time: Duration) {
	let end = *now + time;
	while *now < end {
		*now += ms(10);
		let mut arrived = client.poll(*now);
		while !arrived.is_empty() {
			let mut replies = vec![];
			for mut data in arrived {
				let received = session.handle_input(*now, address(0), address(1), &mut data);
				if !matches!(received, Ok(Received::Handled | Received::Dropped(_))) {
					return;
				}
				let mut out = [0; 1200];
				while let Ok(Some(transmit)) = session.poll_transmit(*now, &mut out) {
					replies.extend(client.handle(*now, &out[..transmit.len]));
				}
			}
			replies.extend(client.poll(*now));
			arrived = replies;
		}
	}
}

/// As above for DTLS 1.2, whose records are all in the plaintext format.
#[test]
fn survives_forged_dtls12_records() {
	let mut now = ms(0);
	let mut session = Session::new(now, config(0, Setup::Passive)).unwrap();
	let mut client = Dtls12Client::new(now);
	run_dtls12(&mut now, &mut session, &mut client, Duration::from_secs(1));
	assert!(client.connected);
	assert_eq!(client.dtls.protocol_version(), Some(ProtocolVersion::DTLS1_2));
	assert_eq!(session.state(), SessionState::Connected);
	let mut out = [0; 1200];
	for record in forged_records() {
		let mut data = record.clone();
		let received = session.handle_input(now, address(0), address(1), &mut data);
		assert!(
			matches!(received, Ok(Received::Handled | Received::Dropped(_))),
			"{record:x?}: {received:?}"
		);
		while session.poll_transmit(now, &mut out).unwrap().is_some() {}
		assert_eq!(session.state(), SessionState::Connected, "{record:x?}");
	}
	run_dtls12(&mut now, &mut session, &mut client, Duration::from_secs(60));
	let report = [RtcpPacket::Pli { sender: 1, media: 2 }];
	session.send_rtcp(now, &report, &mut out).unwrap();
	// The engine still takes what is authentic.
	client.dtls.close().unwrap();
	run_dtls12(&mut now, &mut session, &mut client, ms(50));
	assert_eq!(session.state(), SessionState::Failed(SessionFailure::Closed));
}

#[test]
fn checks_its_configuration() {
	let refused = |config| Session::new(ms(0), config).err();
	assert_eq!(
		refused(config(0, Setup::ActPass)),
		Some(SessionError::Packet(Error::Credentials))
	);
	for mtu in [0, 591, 70_000] {
		let mut config = config(0, Setup::Active);
		config.mtu = mtu;
		assert_eq!(refused(config), Some(SessionError::Packet(Error::Limit)));
	}
	// The clock may jump anywhere.
	let mut session = Session::new(ms(0), config(0, Setup::Active)).unwrap();
	let ended = session.poll_transmit(Duration::MAX, &mut [0; 1200]);
	assert_eq!(ended, Err(SessionError::Failed(SessionFailure::Ice)));
	let mut session = Session::new(ms(0), config(0, Setup::Active)).unwrap();
	let short = session.poll_transmit(ms(0), &mut [0; 1199]);
	assert_eq!(short, Err(SessionError::Packet(Error::Short)));
}

#[test]
fn reloads_an_identity() {
	let [identity, other] = &*IDENTITIES;
	let again = DtlsIdentity::from_der(identity.certificate(), identity.private_key()).unwrap();
	assert_eq!(again.fingerprint(), identity.fingerprint());
	assert_ne!(other.fingerprint(), identity.fingerprint());
	let mixed = DtlsIdentity::from_der(identity.certificate(), other.private_key());
	assert_eq!(mixed.err(), Some(IdentityError));
	assert!(DtlsIdentity::from_der(&[], identity.private_key()).is_err());
	assert!(DtlsIdentity::from_der(identity.certificate(), &[]).is_err());
	assert!(!format!("{identity:?}").contains("private"));
}
