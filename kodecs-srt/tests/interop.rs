//! Live interop over loopback UDP with libsrt's `srt-live-transmit` and FFmpeg: this crate's
//! caller and listener, each sending and receiving, in the clear and under AES-128, 192, and
//! 256 with keys rotated every few hundred packets, over IPv4 and IPv6, through a socket that
//! drops one datagram of media from each libsrt and FFmpeg sender ([`DROPPED`]) and a
//! share of all datagrams each way ([`LOSS`]), plus stream id access control
//! and the reasons each side gives for a refusal.
//!
//! Ignored, as they need `srt-live-transmit` and `ffmpeg` on `PATH`; run them with
//! `just interop`, which the Nightly workflow does.

// A socket and a child process run on the host's clock.
#![expect(
	clippy::disallowed_methods,
	clippy::disallowed_types,
	reason = "real sockets and processes"
)]

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use kodecs_srt::{
	AcceptError, Config, ConnectionId, Dial, Encryption, Event, Instant, Listener, ListenerEvent, Reason, Received,
	access::{CoreRejectReason, RejectReason, ServerRejectReason},
	caller::{ConclusionStep, Connect, ConnectionReject, InductionStep},
	connection::{Action as ConnectionAction, Connection, DuplexConnection, Input as ConnectionInput},
	listener::{AccessControlRequest, AccessControlResponse, Action, Input, MultiplexListener, NextInputContext},
	options::{KeyMaterialRefresh, KeySize, MediaDirection, PacketCount, Passphrase, SocketOptions, StreamId},
	packet::Packet,
	settings::ConnInitSettings,
};
use rand::{RngExt, SeedableRng, rngs::StdRng};

/// How long any one exchange may take; a hung peer fails the test rather than the job.
const TIMEOUT: Duration = Duration::from_secs(30);
const LATENCY: Duration = Duration::from_millis(200);
/// Live mode's payload: seven MPEG-TS packets.
const CHUNK: usize = 1316;
const MESSAGES: usize = 600;
const PASSPHRASE: &str = "an interop passphrase";
/// The stream ids the listener admits, to publish or to play; any other is refused as forbidden.
const PUBLISH: &str = "#!::r=live,m=publish";
const PLAY: &str = "#!::r=live,m=request";
/// What `srt-live-transmit` logs once its output connects: "SRT target connected" as a caller,
/// "Accepted SRT target connection" as a listener.
const CONNECTED: &str = "SRT target conn";
/// A data datagram, well inside the stream, that the receiving socket drops once.
const DROPPED: usize = 100;

#[derive(Clone, Copy, Debug)]
enum Family {
	V4,
	V6,
}

impl Family {
	fn loopback(self) -> IpAddr {
		match self {
			Family::V4 => Ipv4Addr::LOCALHOST.into(),
			Family::V6 => Ipv6Addr::LOCALHOST.into(),
		}
	}

	/// `host:port` as an SRT URL names it.
	fn url_host(self, port: u16) -> String {
		match self {
			Family::V4 => format!("127.0.0.1:{port}"),
			Family::V6 => format!("[::1]:{port}"),
		}
	}
}

/// The encryption a session runs under.
#[derive(Clone, Copy, Debug)]
enum Cipher {
	Clear,
	/// A passphrase, with keys of this many bytes that rotate every 256 packets.
	Aes(KeySize),
}

impl Cipher {
	const ALL: [Cipher; 4] = [
		Cipher::Clear,
		Cipher::Aes(KeySize::AES128),
		Cipher::Aes(KeySize::AES192),
		Cipher::Aes(KeySize::AES256),
	];

	fn key_bytes(self) -> Option<u8> {
		match self {
			Cipher::Clear => None,
			Cipher::Aes(KeySize::AES128) => Some(16),
			Cipher::Aes(KeySize::AES192) => Some(24),
			Cipher::Aes(_) => Some(32),
		}
	}

	/// libsrt's URL query for it.
	fn query(self) -> String {
		match self.key_bytes() {
			None => String::new(),
			Some(bytes) => format!("&passphrase={PASSPHRASE}&pbkeylen={bytes}&kmrefreshrate=256&kmpreannounce=64"),
		}
	}

	fn options(self, direction: MediaDirection) -> SocketOptions {
		let mut options = SocketOptions::default();
		options.receiver.latency = LATENCY;
		options.sender.peer_latency = LATENCY;
		if let Cipher::Aes(key_size) = self {
			options.encryption.direction = direction;
			options.encryption.key_size = key_size;
			options.encryption.passphrase = Some(Passphrase::try_from(PASSPHRASE.to_string()).unwrap());
			options.encryption.km_refresh = KeyMaterialRefresh {
				period: PacketCount(256),
				pre_announcement_period: PacketCount(64),
			};
		}
		options
	}
}

/// A UDP socket that drops `loss` of the datagrams it sends and of those it receives.
struct Socket {
	udp: UdpSocket,
	family: Family,
	start: std::time::Instant,
	loss: f64,
	rng: StdRng,
	/// Data datagrams received so far, for [`Socket::drop_data`].
	data: usize,
	/// The one data datagram, counted from zero, it drops on receipt.
	drop_data: Option<usize>,
	dropped: bool,
}

impl Socket {
	fn bind(family: Family, loss: f64, seed: u64) -> Self {
		Self {
			udp: UdpSocket::bind((family.loopback(), 0)).unwrap(),
			family,
			start: std::time::Instant::now(),
			loss,
			rng: StdRng::seed_from_u64(seed),
			data: 0,
			drop_data: None,
			dropped: false,
		}
	}

	/// Drop the `index`th data datagram the peer sends, so the transfer must recover it.
	fn drop_data(mut self, index: usize) -> Self {
		self.drop_data = Some(index);
		self
	}

	fn port(&self) -> u16 {
		self.udp.local_addr().unwrap().port()
	}

	fn addr(&self) -> SocketAddr {
		self.udp.local_addr().unwrap()
	}

	fn now(&self) -> Instant {
		Instant::from_elapsed(self.start.elapsed())
	}

	fn timed_out(&self) -> bool {
		self.start.elapsed() > TIMEOUT
	}

	fn send(&mut self, (packet, to): &(Packet, SocketAddr)) {
		if self.rng.random_bool(self.loss) {
			return;
		}
		let mut bytes = Vec::new();
		packet.serialize(&mut bytes);
		self.udp.send_to(&bytes, to).unwrap();
	}

	fn send_datagram(&mut self, datagram: &[u8], to: SocketAddr) {
		if !self.rng.random_bool(self.loss) {
			self.udp.send_to(datagram, to).unwrap();
		}
	}

	/// The packet in the next datagram within `wait`, if one arrives and survives the loss.
	fn recv(&mut self, wait: Duration) -> Option<(Packet, SocketAddr)> {
		let (datagram, from) = self.recv_datagram(wait)?;
		Some((self.parse(&datagram), from))
	}

	fn parse(&self, datagram: &[u8]) -> Packet {
		Packet::parse(&mut &datagram[..], matches!(self.family, Family::V6)).expect("libsrt sends valid SRT")
	}

	/// The next datagram within `wait`, if one arrives and survives the loss.
	fn recv_datagram(&mut self, wait: Duration) -> Option<(Bytes, SocketAddr)> {
		self.udp
			.set_read_timeout(Some(wait.clamp(Duration::from_micros(100), Duration::from_millis(100))))
			.unwrap();
		let mut buffer = [0; 1500];
		let (length, from) = match self.udp.recv_from(&mut buffer) {
			Ok(received) => received,
			Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return None,
			// A peer not yet listening answers with an ICMP port unreachable.
			Err(error) if error.kind() == ErrorKind::ConnectionRefused => return None,
			Err(error) => panic!("receiving: {error}"),
		};
		if self.rng.random_bool(self.loss) {
			return None;
		}
		let datagram = Bytes::copy_from_slice(&buffer[..length]);
		if let Packet::Data(_) = self.parse(&datagram) {
			self.data += 1;
			if self.drop_data == Some(self.data - 1) {
				self.dropped = true;
				return None;
			}
		}
		Some((datagram, from))
	}
}

/// Dial `remote` until it accepts or refuses, retransmitting each handshake step.
fn call(
	socket: &mut Socket,
	remote: SocketAddr,
	options: SocketOptions,
	stream_id: Option<&str>,
) -> Result<Connection, ConnectionReject> {
	let settings = ConnInitSettings::try_from(options).unwrap();
	let stream_id = stream_id.map(|id| id.parse::<StreamId>().unwrap());
	let mut rng = StdRng::seed_from_u64(1);
	let (mut induction, packet) = Connect::new(remote, socket.family.loopback(), settings, stream_id, &mut rng).start();
	socket.send(&packet);
	let mut conclusion = loop {
		assert!(!socket.timed_out(), "no induction response");
		let Some(packet) = socket.recv(Duration::from_millis(100)) else {
			socket.send(&induction.retransmit());
			continue;
		};
		match induction.handle_packet(Ok(packet), socket.now()) {
			InductionStep::Concluding(next, packet) => {
				socket.send(&packet);
				break next;
			}
			InductionStep::Pending(next) | InductionStep::NotHandled(next, _) => induction = next,
			InductionStep::Failure(error) => panic!("induction failed: {error}"),
		}
	};
	loop {
		assert!(!socket.timed_out(), "no conclusion response");
		let Some(packet) = socket.recv(Duration::from_millis(100)) else {
			socket.send(&conclusion.retransmit(socket.now()));
			continue;
		};
		match conclusion.handle_packet(Ok(packet), socket.now()) {
			ConclusionStep::Connected(connection) => return Ok(connection),
			ConclusionStep::Rejected(reject) => return Err(reject),
			ConclusionStep::Pending(next) | ConclusionStep::NotHandled(next, _) => conclusion = next,
			ConclusionStep::Failure(error) => panic!("conclusion failed: {error}"),
		}
	}
}

/// Admits [`PUBLISH`] and [`PLAY`], refusing any other stream id as forbidden.
fn admit(request: &AccessControlRequest) -> AccessControlResponse {
	match request.stream_id.as_deref().map(String::as_str) {
		Some(PUBLISH | PLAY) => AccessControlResponse::Accepted(None),
		_ => AccessControlResponse::Rejected(RejectReason::Server(ServerRejectReason::Forbidden)),
	}
}

/// Listen until one caller connects, or return the reason the listener refused it.
fn listen(socket: &mut Socket, options: SocketOptions) -> Result<Connection, RejectReason> {
	let settings = ConnInitSettings::try_from(options).unwrap();
	let mut rng = StdRng::seed_from_u64(2);
	let mut listener = MultiplexListener::new(socket.now(), socket.addr(), settings, &mut rng);
	loop {
		assert!(!socket.timed_out(), "no caller connected");
		let mut input = match socket.recv(Duration::from_millis(100)) {
			Some(packet) => Input::Packet(Ok(packet)),
			None => Input::Timer,
		};
		let mut refused = None;
		loop {
			let action = listener.handle_input(socket.now(), input);
			let next = NextInputContext::for_action(&action);
			match action {
				Action::SendPacket(packet) => socket.send(&packet),
				Action::RequestAccess(session, request) => {
					input = Input::AccessResponse(Some((session, admit(&request))));
					continue;
				}
				Action::RejectConnection(_, reason, packet) => {
					socket.send(&packet);
					refused = Some(reason);
				}
				Action::OpenConnection(_, opened) => {
					let (packet, connection) = *opened;
					if let Some(packet) = packet {
						socket.send(&packet);
					}
					return Ok(connection);
				}
				Action::WaitForInput | Action::Close => break,
				_ => {}
			}
			input = next.input_from(Ok::<_, ()>(()));
		}
		if let Some(reason) = refused {
			return Err(reason);
		}
	}
}

/// Send `messages` on an open connection, paced a millisecond apart, then end the stream once
/// the retransmissions had time to finish (the peers show no progress until they exit) and run
/// the connection until it closes.
fn transfer(socket: &mut Socket, connection: Connection, messages: &[Bytes]) {
	transfer_with_linger(socket, connection, messages, 5 * LATENCY);
}

fn transfer_with_linger(socket: &mut Socket, connection: Connection, messages: &[Bytes], linger: Duration) {
	let mut connection = DuplexConnection::new(connection);
	let mut queued = 0;
	let mut ended = false;
	let pace = Duration::from_millis(1);
	let first = socket.now();
	let due = |index: usize| first.saturating_add(pace * index as u32);
	let end = if linger.is_zero() {
		first
	} else {
		due(messages.len()).saturating_add(linger)
	};
	let mut input = ConnectionInput::Timer;
	loop {
		assert!(!socket.timed_out(), "the transfer never finished");
		let now = socket.now();
		input = match connection.handle_input(now, input) {
			ConnectionAction::SendPacket(packet) => {
				socket.send(&packet);
				ConnectionInput::PacketSent
			}
			ConnectionAction::ReleaseData(_) => panic!("the peer sent media"),
			ConnectionAction::UpdateStatistics(_) => ConnectionInput::StatisticsUpdated,
			ConnectionAction::Close => return,
			ConnectionAction::WaitForData(wait) => {
				if queued < messages.len() && due(queued) <= now {
					queued += 1;
					ConnectionInput::Data(Some((now, messages[queued - 1].clone())))
				} else if queued == messages.len() && !ended && end <= now {
					ended = true;
					ConnectionInput::Data(None)
				} else {
					let mut wait = wait;
					if queued < messages.len() {
						wait = wait.min(due(queued) - now);
					} else if !ended {
						wait = wait.min(end - now);
					}
					match socket.recv(wait) {
						Some(packet) => ConnectionInput::Packet(Ok(packet)),
						None => ConnectionInput::Timer,
					}
				}
			}
		};
	}
}

/// `MESSAGES` payloads of [`CHUNK`] bytes, each distinct.
fn messages() -> Vec<Bytes> {
	let mut rng = StdRng::seed_from_u64(3);
	(0..MESSAGES)
		.map(|_| {
			let mut bytes = vec![0; CHUNK];
			rng.fill(&mut bytes[..]);
			bytes.into()
		})
		.collect()
}

/// `bytes` and 64 chunks of zeros after them: srt-live-transmit can hold the last of what it
/// reads until more arrives, so the trailer is what it holds.
fn padded(bytes: &[u8]) -> Vec<u8> {
	let mut padded = bytes.to_vec();
	padded.resize(bytes.len() + 64 * CHUNK, 0);
	padded
}

fn concat(messages: &[Bytes]) -> Vec<u8> {
	messages.iter().flat_map(|message| message.iter().copied()).collect()
}

/// A child process, killed if the test ends before it does.
struct Peer {
	child: Child,
	stdin: Option<ChildStdin>,
	/// Writes to stdin without blocking the test on the pipe, handing it back once done.
	feeder: Option<JoinHandle<ChildStdin>>,
	stdout: Arc<Mutex<Vec<u8>>>,
	reader: Option<JoinHandle<()>>,
	/// Its stderr, a line at a time, read as it runs.
	stderr: Receiver<String>,
	/// The lines of stderr read so far.
	log: Vec<String>,
}

impl Peer {
	fn spawn(program: &str, args: &[&str]) -> Self {
		let mut child = Command::new(program)
			.args(args)
			.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.unwrap_or_else(|error| panic!("{program} is on PATH: {error}"));
		let stdout = Arc::new(Mutex::new(Vec::new()));
		let mut pipe = child.stdout.take().unwrap();
		let sink = stdout.clone();
		let reader = std::thread::spawn(move || {
			let mut buffer = [0; 65536];
			while let Ok(length @ 1..) = pipe.read(&mut buffer) {
				sink.lock().unwrap().extend_from_slice(&buffer[..length]);
			}
		});
		let (lines, stderr) = mpsc::channel();
		let pipe = BufReader::new(child.stderr.take().unwrap());
		std::thread::spawn(move || {
			for line in pipe.lines() {
				let Ok(line) = line else { break };
				if lines.send(line).is_err() {
					break;
				}
			}
		});
		Self {
			stdin: child.stdin.take(),
			feeder: None,
			child,
			stdout,
			reader: Some(reader),
			stderr,
			log: Vec::new(),
		}
	}

	/// The lines of its stderr so far.
	fn log(&mut self) -> &[String] {
		self.log.extend(self.stderr.try_iter());
		&self.log
	}

	/// Whether a line of its stderr so far contains `needle`.
	fn logged(&mut self, needle: &str) -> bool {
		self.log().iter().any(|line| line.contains(needle))
	}

	/// `srt-live-transmit` from `input` to `output`, exiting once its connection ends.
	fn live_transmit(input: &str, output: &str) -> Self {
		Self::spawn(
			"srt-live-transmit",
			&["-a:no", "-loglevel:error", &format!("-chunk:{CHUNK}"), input, output],
		)
	}

	/// Write `bytes` to its stdin a chunk a millisecond, from another thread so a full pipe never
	/// blocks the test.
	fn feed(&mut self, bytes: Vec<u8>) {
		let mut stdin = self.stdin.take().unwrap();
		// Paced as a live source is: libsrt drops what it reads in a burst past its send rate.
		self.feeder = Some(std::thread::spawn(move || {
			for chunk in bytes.chunks(CHUNK) {
				stdin.write_all(chunk).unwrap();
				std::thread::sleep(Duration::from_millis(1));
			}
			stdin
		}));
	}

	/// Close its stdin once everything fed is written, ending what it reads from there.
	fn close_stdin(&mut self) {
		self.stdin.take();
		if let Some(feeder) = self.feeder.take() {
			drop(feeder.join().unwrap());
		}
	}

	/// Its exit, stdout, and stderr, within [`TIMEOUT`].
	fn wait(mut self) -> Output {
		self.close_stdin();
		let start = std::time::Instant::now();
		let status = loop {
			if let Some(status) = self.child.try_wait().unwrap() {
				break status;
			}
			assert!(start.elapsed() < TIMEOUT, "the peer ran past {TIMEOUT:?}");
			std::thread::sleep(Duration::from_millis(20));
		};
		self.reader.take().unwrap().join().unwrap();
		self.log.extend(self.stderr.iter());
		Output {
			status,
			stdout: std::mem::take(&mut self.stdout.lock().unwrap()),
			stderr: self.log.join("\n").into_bytes(),
		}
	}
}

impl Drop for Peer {
	fn drop(&mut self) {
		let _ = self.child.kill();
		let _ = self.child.wait();
	}
}

/// A free UDP port on loopback, for a peer that listens.
fn free_port(family: Family) -> u16 {
	UdpSocket::bind((family.loopback(), 0))
		.unwrap()
		.local_addr()
		.unwrap()
		.port()
}

/// Every pairing of family and cipher, with the seed for its socket's loss.
fn matrix() -> impl Iterator<Item = (Family, Cipher, u64)> {
	[Family::V4, Family::V6]
		.into_iter()
		.flat_map(|family| Cipher::ALL.into_iter().map(move |cipher| (family, cipher)))
		.zip(10..)
		.map(|((family, cipher), seed)| (family, cipher, seed))
}

/// The share of datagrams each socket drops each way.
const LOSS: f64 = 0.05;

/// End input with the last packet, without waiting for retransmissions or peer playout.
/// Lossless loopback isolates the receiver's TSBPD queue from loss recovery.
#[test]
#[ignore = "requires srt-live-transmit"]
fn libsrt_plays_the_tail_on_immediate_close() {
	let messages = messages();
	let expected = concat(&messages);
	for cipher in [Cipher::Clear, Cipher::Aes(KeySize::AES256)] {
		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let port = free_port(Family::V4);
		let peer = Peer::live_transmit(
			&format!("srt://127.0.0.1:{port}?mode=listener&latency=200{}", cipher.query()),
			"file://con",
		);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let connection = call(&mut socket, remote, cipher.options(MediaDirection::Send), None).unwrap();
		transfer_with_linger(&mut socket, connection, &messages, Duration::ZERO);
		assert_same(&peer.wait().stdout, &expected, &format!("caller {cipher:?}"));

		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let peer = Peer::live_transmit(
			&format!(
				"srt://127.0.0.1:{}?mode=caller&latency=200&streamid={PLAY}{}",
				socket.port(),
				cipher.query()
			),
			"file://con",
		);
		let connection = listen(&mut socket, cipher.options(MediaDirection::Send)).unwrap();
		transfer_with_linger(&mut socket, connection, &messages, Duration::ZERO);
		assert_same(&peer.wait().stdout, &expected, &format!("listener {cipher:?}"));
	}
}

/// Our caller sends to `srt-live-transmit` listening, which writes what it receives to stdout.
#[test]
#[ignore = "requires srt-live-transmit"]
fn caller_sends_to_a_libsrt_listener() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let port = free_port(family);
		let peer = Peer::live_transmit(
			&format!(
				"srt://{}?mode=listener&latency=200{}",
				family.url_host(port),
				cipher.query()
			),
			"file://con",
		);
		let mut socket = Socket::bind(family, LOSS, seed);
		let remote = SocketAddr::new(family.loopback(), port);
		let connection = call(&mut socket, remote, cipher.options(MediaDirection::Send), None)
			.unwrap_or_else(|reject| panic!("{family:?} {cipher:?}: {reject:?}"));
		transfer(&mut socket, connection, &messages);
		let output = peer.wait();
		assert_same(&output.stdout, &expected, &format!("{family:?} {cipher:?}"));
	}
}

/// `srt-live-transmit` calls our listener with the admitted stream id and sends its stdin.
#[test]
#[ignore = "requires srt-live-transmit"]
fn listener_receives_from_a_libsrt_caller() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let mut socket = Socket::bind(family, LOSS, seed).drop_data(DROPPED);
		let mut peer = Peer::live_transmit(
			"file://con",
			&format!(
				"srt://{}?mode=caller&latency=200&streamid={PUBLISH}{}",
				family.url_host(socket.port()),
				cipher.query()
			),
		);
		let connection = listen(&mut socket, cipher.options(MediaDirection::Receive))
			.unwrap_or_else(|reason| panic!("{family:?} {cipher:?}: {reason:?}"));
		// libsrt's caller discards what it reads before it connects.
		let input = Some(padded(&expected));
		let received = transfer_until(&mut socket, connection, expected.len(), &mut peer, input);
		let received = concat(&received);
		let prefix = received.get(..expected.len()).unwrap_or(&received);
		assert_same(prefix, &expected, &format!("{family:?} {cipher:?}"));
		peer.wait();
	}
}

/// Compare the bytes received with those sent, naming where they first differ: libsrt reads its
/// input in whatever pieces the pipe returns, so the messages need not match one for one.
fn assert_same(received: &[u8], sent: &[u8], case: &str) {
	let first = received.iter().zip(sent).position(|(received, sent)| received != sent);
	assert!(
		first.is_none() && received.len() == sent.len(),
		"{case}: {} of {} bytes arrived, first differing at {first:?}",
		received.len(),
		sent.len()
	);
}

/// Receive from a peer until `length` bytes arrive, then let it end the stream, feeding `input` to
/// its stdin once it logs [`CONNECTED`]. Its log is watched here rather than before, so a
/// conclusion request it retransmits, when our response is lost, is still answered.
fn transfer_until(
	socket: &mut Socket,
	connection: Connection,
	length: usize,
	peer: &mut Peer,
	mut input: Option<Vec<u8>>,
) -> Vec<Bytes> {
	// srt-live-transmit holds its connection open past the end of its input, so once everything
	// arrived, end its input and close ours, which its exit then follows.
	let mut connection = DuplexConnection::new(connection);
	let mut received = Vec::new();
	let mut total = 0;
	let mut event = ConnectionInput::Timer;
	loop {
		assert!(
			!socket.timed_out(),
			"{total} of {length} bytes arrived, and the connection stayed open: {:?}",
			peer.log()
		);
		if input.is_some() && peer.logged(CONNECTED) {
			peer.feed(input.take().unwrap());
		}
		event = match connection.handle_input(socket.now(), event) {
			ConnectionAction::SendPacket(packet) => {
				socket.send(&packet);
				ConnectionInput::PacketSent
			}
			ConnectionAction::ReleaseData((_, data)) => {
				total += data.len();
				received.push(data);
				if total >= length && (peer.stdin.is_some() || peer.feeder.is_some()) {
					peer.close_stdin();
					ConnectionInput::Data(None)
				} else {
					ConnectionInput::DataReleased
				}
			}
			ConnectionAction::UpdateStatistics(_) => ConnectionInput::StatisticsUpdated,
			ConnectionAction::Close => {
				assert!(
					socket.drop_data.is_none() || socket.dropped,
					"the peer sent too little for the drop"
				);
				return received;
			}
			ConnectionAction::WaitForData(wait) => match socket.recv(wait) {
				Some(packet) => ConnectionInput::Packet(Ok(packet)),
				None => ConnectionInput::Timer,
			},
		};
	}
}

/// Our caller receives from `srt-live-transmit` listening and sending its stdin.
#[test]
#[ignore = "requires srt-live-transmit"]
fn caller_receives_from_a_libsrt_listener() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let port = free_port(family);
		let mut peer = Peer::live_transmit(
			"file://con",
			&format!(
				"srt://{}?mode=listener&latency=200{}",
				family.url_host(port),
				cipher.query()
			),
		);
		let mut socket = Socket::bind(family, LOSS, seed).drop_data(DROPPED);
		let remote = SocketAddr::new(family.loopback(), port);
		let connection = call(&mut socket, remote, cipher.options(MediaDirection::Receive), None)
			.unwrap_or_else(|reject| panic!("{family:?} {cipher:?}: {reject:?}"));
		// libsrt's listener discards what it reads before a caller connects.
		let input = Some(padded(&expected));
		let received = transfer_until(&mut socket, connection, expected.len(), &mut peer, input);
		let received = concat(&received);
		let prefix = received.get(..expected.len()).unwrap_or(&received);
		assert_same(prefix, &expected, &format!("{family:?} {cipher:?}"));
		peer.wait();
	}
}

/// `srt-live-transmit` calls our listener to receive what it sends.
#[test]
#[ignore = "requires srt-live-transmit"]
fn listener_sends_to_a_libsrt_caller() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let mut socket = Socket::bind(family, LOSS, seed);
		let peer = Peer::live_transmit(
			&format!(
				"srt://{}?mode=caller&latency=200&streamid={PUBLISH}{}",
				family.url_host(socket.port()),
				cipher.query()
			),
			"file://con",
		);
		let connection = listen(&mut socket, cipher.options(MediaDirection::Send))
			.unwrap_or_else(|reason| panic!("{family:?} {cipher:?}: {reason:?}"));
		transfer(&mut socket, connection, &messages);
		let output = peer.wait();
		assert_same(&output.stdout, &expected, &format!("{family:?} {cipher:?}"));
	}
}

/// The listener refuses a stream id it does not admit, and libsrt's caller reports the reason.
#[test]
#[ignore = "requires srt-live-transmit"]
fn listener_refuses_a_stream_id_and_libsrt_reports_why() {
	let mut socket = Socket::bind(Family::V4, 0.0, 0);
	let peer = Peer::spawn(
		"srt-live-transmit",
		&[
			"-a:no",
			"file://con",
			&format!(
				"srt://127.0.0.1:{}?mode=caller&streamid=#!::r=other,m=publish",
				socket.port()
			),
		],
	);
	let reason = listen(&mut socket, Cipher::Clear.options(MediaDirection::Receive)).expect_err("admitted");
	assert_eq!(reason, RejectReason::Server(ServerRejectReason::Forbidden));
	// It exits cleanly however the connection ends, but logs the refusal: libsrt names
	// application reasons past 2000 by their predefined code, here 403.
	let stderr = String::from_utf8_lossy(&peer.wait().stderr).into_owned();
	assert!(stderr.contains("PREDEFINED:403"), "no refusal reported: {stderr}");
}

/// A libsrt caller with a valid passphrase must still meet our listener's minimum.
#[test]
#[ignore = "requires srt-live-transmit"]
fn listener_requires_its_minimum_key_size() {
	let mut socket = Socket::bind(Family::V4, 0.0, 0);
	let _peer = Peer::live_transmit(
		"file://con",
		&format!(
			"srt://127.0.0.1:{}?mode=caller&streamid={PUBLISH}{}",
			socket.port(),
			Cipher::Aes(KeySize::AES128).query()
		),
	);
	let options = Cipher::Aes(KeySize::AES256).options(MediaDirection::Receive);
	assert_eq!(
		listen(&mut socket, options).expect_err("admitted"),
		RejectReason::Core(CoreRejectReason::Unsecure)
	);
}

/// libsrt's listener refuses our caller with a wrong passphrase as `BADSECRET`, and with none
/// as `UNSECURE`.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_libsrt_listener_refuses_bad_keys() {
	let mut wrong = Cipher::Aes(KeySize::AES128).options(MediaDirection::Send);
	wrong.encryption.passphrase = Some(Passphrase::try_from("not the passphrase".to_string()).unwrap());
	for (options, expected) in [
		(wrong, CoreRejectReason::BadSecret),
		(Cipher::Clear.options(MediaDirection::Send), CoreRejectReason::Unsecure),
	] {
		let port = free_port(Family::V4);
		let _peer = Peer::live_transmit(
			&format!(
				"srt://127.0.0.1:{port}?mode=listener{}",
				Cipher::Aes(KeySize::AES128).query()
			),
			"file://con",
		);
		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let reject = call(&mut socket, remote, options, None).expect_err("connected");
		assert_eq!(reject, ConnectionReject::Rejected(RejectReason::Core(expected)));
	}
}

/// What each side of a [`kodecs_srt::Connection`] asks for.
fn config() -> Config {
	Config::default()
		.with_latency(LATENCY)
		.and_then(|config| config.with_peer_latency(LATENCY))
		.unwrap()
}

/// `cipher` under `passphrase` for media in `direction`, or plaintext without one.
fn encryption(passphrase: Option<&str>, cipher: Cipher, direction: MediaDirection) -> Option<Encryption> {
	passphrase.map(|passphrase| Encryption {
		direction,
		key_size: cipher.options(direction).encryption.key_size,
		passphrase: passphrase.to_string().try_into().unwrap(),
	})
}

/// Dial `remote` with a [`kodecs_srt::Connection`].
fn dial(
	socket: &Socket,
	remote: SocketAddr,
	passphrase: Option<&str>,
	cipher: Cipher,
	direction: MediaDirection,
) -> kodecs_srt::Connection {
	let dial = Dial {
		remote,
		local: None,
		stream_id: None,
		encryption: encryption(passphrase, cipher, direction),
	};
	kodecs_srt::Connection::dial(socket.now(), dial, &config(), &mut StdRng::seed_from_u64(1))
}

/// The [`Listener`] an accepted connection's datagrams come through, and its id there.
type Accepted = (Listener, ConnectionId);

/// Listen with a [`Listener`] until one caller connects, admitting only [`PUBLISH`] and [`PLAY`], or
/// return the reason it was refused.
fn accept(
	socket: &mut Socket,
	cipher: Cipher,
	direction: MediaDirection,
) -> Result<(Accepted, kodecs_srt::Connection), RejectReason> {
	let mut listener = Listener::new(socket.now(), &config(), &mut StdRng::seed_from_u64(2));
	loop {
		assert!(!socket.timed_out(), "no caller connected");
		let received = socket.recv_datagram(Duration::from_millis(100));
		let now = socket.now();
		listener.handle_timeout(now);
		let event = received.and_then(|(datagram, from)| listener.handle(now, Received::new(from, None, datagram)));
		let mut refused = None;
		if let Some(ListenerEvent::Incoming(incoming)) = event {
			assert_eq!(incoming.key_size().map(KeySize::as_raw), cipher.key_bytes());
			if !matches!(incoming.stream_id(), Some(PUBLISH | PLAY)) {
				let reason = ServerRejectReason::Forbidden.into();
				listener.reject(incoming, reason);
				refused = Some(reason);
			} else {
				let passphrase = cipher.key_bytes().map(|_| PASSPHRASE);
				match listener.accept(now, incoming, encryption(passphrase, cipher, direction)) {
					Ok((id, connection)) => return Ok(((listener, id), connection)),
					Err(AcceptError::Refused(reason)) => refused = Some(reason),
					Err(error) => panic!("{error}"),
				}
			}
		}
		answer(socket, &mut listener);
		if let Some(reason) = refused {
			return Err(reason);
		}
	}
}

/// Send what `listener` answers its callers.
fn answer(socket: &mut Socket, listener: &mut Listener) {
	let mut buf = Vec::new();
	while let Some(transmit) = listener.poll_transmit(&mut buf) {
		socket.send_datagram(&buf, transmit.remote);
	}
}

/// Run a connection, dialed or `accepted`, until it ends, and return why. `turn` gets the connection
/// and what it released since the last turn, and returns when it next has something to do.
fn drive(
	socket: &mut Socket,
	connection: &mut kodecs_srt::Connection,
	mut accepted: Option<Accepted>,
	mut turn: impl FnMut(Instant, &mut kodecs_srt::Connection, Vec<Bytes>) -> Option<Instant>,
) -> Reason {
	let mut buf = Vec::new();
	let mut connected = false;
	loop {
		assert!(!socket.timed_out(), "the connection never ended");
		let now = socket.now();
		connection.handle_timeout(now);
		let released = std::iter::from_fn(|| connection.poll_recv(now))
			.map(|(_, payload)| payload)
			.collect();
		let next = connected.then(|| turn(now, connection, released)).flatten();
		while let Some(transmit) = connection.poll_transmit(now, u64::MAX, 8, &mut buf) {
			for datagram in buf.chunks(transmit.segment_size.unwrap_or(buf.len())) {
				socket.send_datagram(datagram, transmit.remote);
			}
		}
		while let Some(event) = connection.poll_event() {
			match event {
				Event::Connected(_) => connected = true,
				Event::Closed(reason) => return reason,
				event => panic!("unexpected {event:?}"),
			}
		}
		let wake = connection.poll_timeout().into_iter().chain(next).min();
		let wait = wake.map_or(TIMEOUT, |wake| wake.max(now) - now);
		let Some((datagram, from)) = socket.recv_datagram(wait) else {
			continue;
		};
		let received = Received::new(from, None, datagram);
		let Some((listener, id)) = &mut accepted else {
			connection.handle(socket.now(), received);
			continue;
		};
		if let Some(ListenerEvent::Connection(to, received)) = listener.handle(socket.now(), received) {
			assert_eq!(to, *id);
			connection.handle(socket.now(), received);
		}
		// A copy of an induction can still arrive.
		answer(socket, listener);
	}
}

/// Send `messages` a millisecond apart, then close once there was time for the last repairs.
fn send_all(
	socket: &mut Socket,
	connection: &mut kodecs_srt::Connection,
	accepted: Option<Accepted>,
	messages: &[Bytes],
) {
	let mut left = messages.iter();
	let mut due = None;
	let reason = drive(socket, connection, accepted, |now, connection, released| {
		assert!(released.is_empty(), "the peer sent media");
		let at = due.unwrap_or(now);
		if at > now {
			return due;
		}
		due = Some(match left.next() {
			Some(message) => {
				connection.send(now, now, message.clone()).unwrap();
				at.saturating_add(match left.len() {
					0 => 5 * LATENCY,
					_ => Duration::from_millis(1),
				})
			}
			None => {
				connection.close(now);
				return None;
			}
		});
		due
	});
	assert_eq!(reason, Reason::Local);
}

/// Feed `expected` to `peer` once it connects, and receive it all before closing.
fn receive_all(
	socket: &mut Socket,
	connection: &mut kodecs_srt::Connection,
	accepted: Option<Accepted>,
	mut peer: Peer,
	expected: &[u8],
	case: &str,
) {
	let mut received = Vec::new();
	// libsrt discards what it reads before it connects.
	let mut input = Some(padded(expected));
	let reason = drive(socket, connection, accepted, |now, connection, released| {
		if input.is_some() && peer.logged(CONNECTED) {
			peer.feed(input.take().unwrap());
		}
		received.extend(released.into_iter().flatten());
		if received.len() >= expected.len() {
			peer.close_stdin();
			connection.close(now);
		}
		None
	});
	assert_eq!(reason, Reason::Local, "{case}");
	assert!(socket.dropped, "the peer sent too little for the drop");
	let prefix = received.get(..expected.len()).unwrap_or(&received);
	assert_same(prefix, expected, case);
	peer.wait();
}

/// A dialed connection sends to `srt-live-transmit` listening.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_dialed_connection_sends_to_libsrt() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let port = free_port(family);
		let peer = Peer::live_transmit(
			&format!(
				"srt://{}?mode=listener&latency=200{}",
				family.url_host(port),
				cipher.query()
			),
			"file://con",
		);
		let mut socket = Socket::bind(family, LOSS, seed);
		let remote = SocketAddr::new(family.loopback(), port);
		let passphrase = cipher.key_bytes().map(|_| PASSPHRASE);
		let mut connection = dial(&socket, remote, passphrase, cipher, MediaDirection::Send);
		send_all(&mut socket, &mut connection, None, &messages);
		assert_same(&peer.wait().stdout, &expected, &format!("{family:?} {cipher:?}"));
	}
}

/// A dialed connection receives from `srt-live-transmit` listening, which rotates its keys.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_dialed_connection_receives_from_libsrt() {
	let expected = concat(&messages());
	for (family, cipher, seed) in matrix() {
		let port = free_port(family);
		let peer = Peer::live_transmit(
			"file://con",
			&format!(
				"srt://{}?mode=listener&latency=200{}",
				family.url_host(port),
				cipher.query()
			),
		);
		let mut socket = Socket::bind(family, LOSS, seed).drop_data(DROPPED);
		let remote = SocketAddr::new(family.loopback(), port);
		let passphrase = cipher.key_bytes().map(|_| PASSPHRASE);
		let mut connection = dial(&socket, remote, passphrase, cipher, MediaDirection::Receive);
		let case = format!("{family:?} {cipher:?}");
		receive_all(&mut socket, &mut connection, None, peer, &expected, &case);
	}
}

/// A connection a [`Listener`] accepted sends to `srt-live-transmit` calling.
#[test]
#[ignore = "requires srt-live-transmit"]
fn an_accepted_connection_sends_to_libsrt() {
	let messages = messages();
	let expected = concat(&messages);
	for (family, cipher, seed) in matrix() {
		let mut socket = Socket::bind(family, LOSS, seed);
		let peer = Peer::live_transmit(
			&format!(
				"srt://{}?mode=caller&latency=200&streamid={PLAY}{}",
				family.url_host(socket.port()),
				cipher.query()
			),
			"file://con",
		);
		let case = format!("{family:?} {cipher:?}");
		let (accepted, mut connection) =
			accept(&mut socket, cipher, MediaDirection::Send).unwrap_or_else(|reason| panic!("{case}: {reason}"));
		send_all(&mut socket, &mut connection, Some(accepted), &messages);
		assert_same(&peer.wait().stdout, &expected, &case);
	}
}

/// A connection a [`Listener`] accepted receives from `srt-live-transmit` calling, which rotates its
/// keys.
#[test]
#[ignore = "requires srt-live-transmit"]
fn an_accepted_connection_receives_from_libsrt() {
	let expected = concat(&messages());
	for (family, cipher, seed) in matrix() {
		let mut socket = Socket::bind(family, LOSS, seed).drop_data(DROPPED);
		let peer = Peer::live_transmit(
			"file://con",
			&format!(
				"srt://{}?mode=caller&latency=200&streamid={PUBLISH}{}",
				family.url_host(socket.port()),
				cipher.query()
			),
		);
		let case = format!("{family:?} {cipher:?}");
		let (accepted, mut connection) =
			accept(&mut socket, cipher, MediaDirection::Receive).unwrap_or_else(|reason| panic!("{case}: {reason}"));
		receive_all(&mut socket, &mut connection, Some(accepted), peer, &expected, &case);
	}
}

/// libsrt's caller reports why a [`Listener`] refused it.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_libsrt_caller_reports_a_listener_refusal() {
	let mut socket = Socket::bind(Family::V4, 0.0, 0);
	let url = format!(
		"srt://127.0.0.1:{}?mode=caller&streamid=#!::r=other,m=publish",
		socket.port()
	);
	let peer = Peer::spawn("srt-live-transmit", &["-a:no", "file://con", &url]);
	let refused = accept(&mut socket, Cipher::Clear, MediaDirection::Receive);
	assert_eq!(refused.err(), Some(ServerRejectReason::Forbidden.into()));
	let stderr = String::from_utf8_lossy(&peer.wait().stderr).into_owned();
	assert!(stderr.contains("PREDEFINED:403"), "no refusal reported: {stderr}");
}

/// Aborting a connection a [`Listener`] just accepted refuses libsrt's caller at once, rather than
/// leave it to wait out its 3 s timeout or think it connected.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_libsrt_caller_reports_an_accepted_connection_aborted_at_once() {
	for cipher in [Cipher::Clear, Cipher::Aes(KeySize::AES128)] {
		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let url = format!(
			"srt://127.0.0.1:{}?mode=caller&streamid={PUBLISH}{}",
			socket.port(),
			cipher.query()
		);
		let peer = Peer::spawn("srt-live-transmit", &["-a:no", "file://con", &url]);
		let (accepted, mut connection) = accept(&mut socket, cipher, MediaDirection::Receive).unwrap();
		connection.abort(socket.now());
		let reason = drive(&mut socket, &mut connection, Some(accepted), |_, _, _| None);
		assert_eq!(reason, Reason::Aborted);
		let stderr = String::from_utf8_lossy(&peer.wait().stderr).into_owned();
		assert!(
			stderr.contains("ERROR:CLOSE"),
			"{cipher:?}: no refusal reported: {stderr}"
		);
	}
}

/// libsrt's refusal of a dialed connection says why.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_dialed_connection_reports_a_libsrt_refusal() {
	for (passphrase, expected) in [
		(Some("not the passphrase"), CoreRejectReason::BadSecret),
		(None, CoreRejectReason::Unsecure),
	] {
		let cipher = Cipher::Aes(KeySize::AES128);
		let port = free_port(Family::V4);
		let _peer = Peer::live_transmit(
			&format!("srt://127.0.0.1:{port}?mode=listener{}", cipher.query()),
			"file://con",
		);
		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let mut connection = dial(&socket, remote, passphrase, cipher, MediaDirection::Send);
		let reason = drive(&mut socket, &mut connection, None, |_, _, _| None);
		assert_eq!(reason, Reason::Refused(RejectReason::Core(expected)));
	}
}

/// An empty directory for one test's files.
fn scratch(name: &str) -> PathBuf {
	let dir = std::env::temp_dir().join(format!("kodecs-srt-interop-{}-{name}", std::process::id()));
	let _ = std::fs::remove_dir_all(&dir);
	std::fs::create_dir_all(&dir).unwrap();
	dir
}

fn ffmpeg(args: &[&str]) -> Peer {
	let mut all = vec!["-hide_banner", "-loglevel", "error", "-nostdin", "-y"];
	all.extend_from_slice(args);
	Peer::spawn("ffmpeg", &all)
}

/// Three seconds of test pattern as H.264 in MPEG-TS.
fn transport_stream(dir: &Path) -> PathBuf {
	let out = dir.join("source.ts");
	let output = ffmpeg(&[
		"-f",
		"lavfi",
		"-i",
		"testsrc2=size=320x240:rate=30:duration=3",
		"-c:v",
		"libx264",
		"-g",
		"30",
		"-f",
		"mpegts",
		out.to_str().unwrap(),
	])
	.wait();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	out
}

/// Each packet's stream, timestamps, size, and checksum, which a remux keeps.
fn frames(file: &Path) -> String {
	let output = ffmpeg(&[
		"-i",
		file.to_str().unwrap(),
		"-map",
		"0",
		"-c",
		"copy",
		"-f",
		"framecrc",
		"-",
	])
	.wait();
	assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
	let frames = String::from_utf8(output.stdout).unwrap();
	frames
		.lines()
		.filter(|line| !line.starts_with('#'))
		.collect::<Vec<_>>()
		.join("\n")
}

/// ffmpeg's SRT URL query for a cipher; its latency is in microseconds.
fn ffmpeg_query(cipher: Cipher) -> String {
	let mut query = format!("latency={}", LATENCY.as_micros());
	if let Some(bytes) = cipher.key_bytes() {
		query += &format!("&passphrase={PASSPHRASE}&pbkeylen={bytes}&kmrefreshrate=256&kmpreannounce=64");
	}
	query
}

/// FFmpeg sending `source` to `url` live, twice over: libsrt's live mode closes without waiting
/// for an acknowledgement, abandoning a lost last packet, so the second pass is the trailer it
/// may abandon, as [`padded`] is for srt-live-transmit.
fn ffmpeg_sends(source: &Path, url: &str) -> Peer {
	ffmpeg(&[
		"-re",
		"-stream_loop",
		"1",
		"-i",
		source.to_str().unwrap(),
		"-c",
		"copy",
		"-f",
		"mpegts",
		url,
	])
}

/// Assert that the frames remuxed from `received` begin with every frame of `source`.
fn assert_frames_begin(received: &Path, source: &Path, case: &str) {
	let (received, source) = (frames(received), frames(source));
	let length = source.lines().count();
	let prefix: Vec<_> = received.lines().take(length).collect();
	assert_eq!(prefix, source.lines().collect::<Vec<_>>(), "{case}");
}

/// FFmpeg publishes MPEG-TS to our listener, and every packet of its first pass arrives.
#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_publishes_to_the_listener() {
	let dir = scratch("ffmpeg-publishes");
	let source = transport_stream(&dir);
	let expected = std::fs::read(&source).unwrap();
	for (cipher, seed) in [(Cipher::Clear, 30), (Cipher::Aes(KeySize::AES128), 31)] {
		let mut socket = Socket::bind(Family::V4, LOSS, seed).drop_data(DROPPED);
		let url = format!(
			"srt://127.0.0.1:{}?streamid={PUBLISH}&{}",
			socket.port(),
			ffmpeg_query(cipher)
		);
		let mut peer = ffmpeg_sends(&source, &url);
		let connection = listen(&mut socket, cipher.options(MediaDirection::Receive))
			.unwrap_or_else(|reason| panic!("{cipher:?}: {reason:?}"));
		// FFmpeg remuxes, so the stream is not byte for byte the file; read until it ends.
		let received = transfer_until(&mut socket, connection, usize::MAX, &mut peer, None);
		let output = peer.wait();
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let file = dir.join("received.ts");
		std::fs::write(&file, concat(&received)).unwrap();
		assert_frames_begin(&file, &source, &format!("{cipher:?}"));
		assert!(concat(&received).len() >= expected.len() / 2);
	}
}

/// Our caller publishes an MPEG-TS file to `ffmpeg -listen`, which remuxes every packet.
#[test]
#[ignore = "requires ffmpeg"]
fn caller_publishes_to_ffmpeg() {
	let dir = scratch("caller-publishes");
	let source = transport_stream(&dir);
	let file = std::fs::read(&source).unwrap();
	let messages: Vec<Bytes> = file.chunks(CHUNK).map(Bytes::copy_from_slice).collect();
	for (cipher, seed) in [(Cipher::Clear, 40), (Cipher::Aes(KeySize::AES256), 41)] {
		let port = free_port(Family::V4);
		let received = dir.join("received.ts");
		let url = format!("srt://127.0.0.1:{port}?mode=listener&{}", ffmpeg_query(cipher));
		let peer = ffmpeg(&["-i", &url, "-c", "copy", "-f", "mpegts", received.to_str().unwrap()]);
		let mut socket = Socket::bind(Family::V4, LOSS, seed);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let connection = call(&mut socket, remote, cipher.options(MediaDirection::Send), None)
			.unwrap_or_else(|reject| panic!("{cipher:?}: {reject:?}"));
		transfer(&mut socket, connection, &messages);
		let output = peer.wait();
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		assert_eq!(frames(&received), frames(&source), "{cipher:?}");
	}
}

/// `ffmpeg -listen` serves an MPEG-TS file to our caller, and every packet of its first pass
/// arrives.
#[test]
#[ignore = "requires ffmpeg"]
fn caller_plays_from_ffmpeg() {
	let dir = scratch("caller-plays");
	let source = transport_stream(&dir);
	for (cipher, seed) in [(Cipher::Clear, 50), (Cipher::Aes(KeySize::AES192), 51)] {
		let port = free_port(Family::V4);
		let url = format!("srt://127.0.0.1:{port}?mode=listener&{}", ffmpeg_query(cipher));
		let mut peer = ffmpeg_sends(&source, &url);
		let mut socket = Socket::bind(Family::V4, LOSS, seed).drop_data(DROPPED);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let connection = call(&mut socket, remote, cipher.options(MediaDirection::Receive), None)
			.unwrap_or_else(|reject| panic!("{cipher:?}: {reject:?}"));
		let received = transfer_until(&mut socket, connection, usize::MAX, &mut peer, None);
		let output = peer.wait();
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let file = dir.join("received.ts");
		std::fs::write(&file, concat(&received)).unwrap();
		assert_frames_begin(&file, &source, &format!("{cipher:?}"));
	}
}

/// FFmpeg calls our listener to play, and remuxes every packet of the file it serves.
#[test]
#[ignore = "requires ffmpeg"]
fn listener_serves_ffmpeg() {
	let dir = scratch("listener-serves");
	let source = transport_stream(&dir);
	let file = std::fs::read(&source).unwrap();
	let messages: Vec<Bytes> = file.chunks(CHUNK).map(Bytes::copy_from_slice).collect();
	for (cipher, seed) in [(Cipher::Clear, 60), (Cipher::Aes(KeySize::AES192), 61)] {
		let mut socket = Socket::bind(Family::V4, LOSS, seed);
		let received = dir.join("received.ts");
		let url = format!(
			"srt://127.0.0.1:{}?streamid={PLAY}&{}",
			socket.port(),
			ffmpeg_query(cipher)
		);
		let peer = ffmpeg(&["-i", &url, "-c", "copy", "-f", "mpegts", received.to_str().unwrap()]);
		let connection = listen(&mut socket, cipher.options(MediaDirection::Send))
			.unwrap_or_else(|reason| panic!("{cipher:?}: {reason:?}"));
		transfer(&mut socket, connection, &messages);
		let output = peer.wait();
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		assert_eq!(frames(&received), frames(&source), "{cipher:?}");
	}
}
