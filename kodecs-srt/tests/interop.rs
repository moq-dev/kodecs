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
use std::process::{Child, ChildStdin, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use kodecs_srt::{
	AcceptError, Config, Connection, ConnectionId, Dial, Encryption, Event, Instant, KeySize, Listener, ListenerEvent,
	MediaDirection, Reason, Received,
	access::{CoreRejectReason, RejectReason, ServerRejectReason},
};
use rand::{Rng, RngExt, SeedableRng, rngs::StdRng};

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

	/// Ours for it, under `passphrase` and for media in `direction`.
	fn encryption(self, passphrase: &str, direction: MediaDirection) -> Option<Encryption> {
		match self {
			Cipher::Clear => None,
			Cipher::Aes(key_size) => Some(Encryption {
				direction,
				key_size,
				passphrase: passphrase.to_string().try_into().unwrap(),
			}),
		}
	}
}

/// A UDP socket that drops `loss` of the datagrams it sends and of those it receives.
struct Socket {
	udp: UdpSocket,
	start: std::time::Instant,
	loss: f64,
	rng: StdRng,
	/// Data datagrams received so far, for [`Socket::drop_data`].
	data: usize,
	/// The one data datagram, counted from zero, it drops on receipt.
	drop_data: Option<usize>,
	dropped: bool,
	/// Datagrams sent so far, the last of them, and when it left.
	sent: usize,
	last_sent: Option<(Instant, Bytes)>,
}

impl Socket {
	fn bind(family: Family, loss: f64, seed: u64) -> Self {
		Self {
			udp: UdpSocket::bind((family.loopback(), 0)).unwrap(),
			start: std::time::Instant::now(),
			loss,
			rng: StdRng::seed_from_u64(seed),
			data: 0,
			drop_data: None,
			dropped: false,
			sent: 0,
			last_sent: None,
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

	fn now(&self) -> Instant {
		Instant::from_elapsed(self.start.elapsed())
	}

	fn timed_out(&self) -> bool {
		self.start.elapsed() > TIMEOUT
	}

	fn send(&mut self, datagram: &[u8], to: SocketAddr) {
		if !self.rng.random_bool(self.loss) {
			self.udp.send_to(datagram, to).unwrap();
			self.sent += 1;
			self.last_sent = Some((self.now(), Bytes::copy_from_slice(datagram)));
		}
	}

	/// The next datagram within `wait`, if one arrives and survives the loss.
	fn recv(&mut self, wait: Duration) -> Option<(Bytes, SocketAddr)> {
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
		// SHUTDOWN is sent once, so losing it would end the stream as idle instead.
		let shutdown = buffer[..2] == [0x80, 0x05];
		if !shutdown && self.rng.random_bool(self.loss) {
			return None;
		}
		let datagram = Bytes::copy_from_slice(&buffer[..length]);
		// Control packets set the first bit.
		if datagram[0] & 0x80 == 0 {
			self.data += 1;
			if self.drop_data == Some(self.data - 1) {
				self.dropped = true;
				return None;
			}
		}
		Some((datagram, from))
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
	/// Its program and arguments, for [`Peer::fail`].
	command: String,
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
			command: format!("{program} {args:?}"),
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

	/// Wait until `srt-live-transmit`, reading stdin and calling us, polls its SRT socket.
	///
	/// It registers the socket with its epoll only after `srt_connect` returns, and libsrt raises no
	/// event for a socket that failed before then (`CUDT::addEPoll` in 1.5.7), so a refusal that
	/// beats the registration leaves it polling forever. It reads stdin only after registering, so
	/// it has once it takes more than the pipe holds.
	fn wait_polling(&mut self, case: &str) {
		// A pipe holds 16 pages, of 64 KiB at the largest.
		const PIPE: usize = 16 * 64 * 1024;
		let mut stdin = self.stdin.take().unwrap();
		let (done, written) = mpsc::channel();
		std::thread::spawn(move || {
			let result = stdin.write_all(&vec![0; PIPE + 1]).map(|()| stdin);
			let _ = done.send(result);
		});
		match written.recv_timeout(TIMEOUT) {
			Ok(Ok(stdin)) => self.stdin = Some(stdin),
			Ok(Err(error)) => {
				// It is exiting; what it says of why comes first.
				self.exited(case);
				self.log.extend(self.stderr.iter());
				self.fail(case, &format!("closed its stdin: {error}"))
			}
			Err(_) => self.fail(case, &format!("read too little of its stdin in {TIMEOUT:?}")),
		}
	}

	/// Panic with `problem` and all there is to know of the peer.
	fn fail(&mut self, case: &str, problem: &str) -> ! {
		let status = match self.child.try_wait() {
			Ok(Some(status)) => status.to_string(),
			Ok(None) => "still running".to_string(),
			Err(error) => format!("unknown: {error}"),
		};
		let log = self.log().join("\n");
		// A copy, as panicking with the lock would poison it for the reader.
		let stdout = self.stdout.lock().unwrap().clone();
		// Media can be megabytes of binary.
		let head = String::from_utf8_lossy(&stdout[..stdout.len().min(1024)]);
		panic!(
			"{case}: the peer {problem}\ncommand: {}\nstatus: {status}\nstderr:\n{log}\nstdout, {} bytes: {head:?}",
			self.command,
			stdout.len(),
		);
	}

	/// Its exit status, within [`TIMEOUT`], or a failure that names `case`.
	fn exited(&mut self, case: &str) -> ExitStatus {
		let start = std::time::Instant::now();
		loop {
			if let Some(status) = self.child.try_wait().unwrap() {
				return status;
			}
			if start.elapsed() >= TIMEOUT {
				self.fail(case, &format!("ran past {TIMEOUT:?}"));
			}
			std::thread::sleep(Duration::from_millis(20));
		}
	}

	/// Its exit, stdout, and stderr, within [`TIMEOUT`], or a failure that names `case`.
	fn wait(mut self, case: &str) -> Output {
		self.close_stdin();
		let status = self.exited(case);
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

/// What each side of a [`Connection`] asks for, with our keys rotated as often as libsrt's.
fn config() -> Config {
	let config = Config::default()
		.with_latency(LATENCY)
		.and_then(|config| config.with_peer_latency(LATENCY))
		.unwrap();
	kodecs_srt::fuzz::with_key_refresh(config, 256, 64)
}

/// Dial `remote` with a [`Connection`].
fn dial(socket: &Socket, remote: SocketAddr, encryption: Option<Encryption>) -> Connection {
	let dial = Dial {
		remote,
		local: None,
		stream_id: None,
		encryption,
	};
	let mut seed = [0; 32];
	StdRng::seed_from_u64(1).fill_bytes(&mut seed);
	Connection::dial(socket.now(), dial, &config(), seed)
}

/// The [`Listener`] an accepted connection's datagrams come through, and its id there.
type Accepted = (Listener, ConnectionId);

/// Listen with a [`Listener`] until one caller connects, admitting only [`PUBLISH`] and [`PLAY`], or
/// return the reason it was refused.
fn accept(
	socket: &mut Socket,
	cipher: Cipher,
	direction: MediaDirection,
) -> Result<(Accepted, Connection), RejectReason> {
	let mut seed = [0; 32];
	StdRng::seed_from_u64(2).fill_bytes(&mut seed);
	let mut listener = Listener::new(socket.now(), &config(), seed);
	loop {
		assert!(!socket.timed_out(), "no caller connected");
		let received = socket.recv(Duration::from_millis(100));
		let now = socket.now();
		listener.handle_timeout(now);
		let event = received.and_then(|(datagram, from)| listener.handle(now, Received::new(from, None, datagram)));
		let mut refused = None;
		if let Some(ListenerEvent::Incoming(incoming)) = event {
			let key_bytes = incoming.key_size().map(KeySize::as_raw);
			if !matches!(incoming.stream_id(), Some(PUBLISH | PLAY)) {
				let reason = ServerRejectReason::Forbidden.into();
				listener.reject(incoming, reason);
				refused = Some(reason);
			} else {
				match listener.accept(now, incoming, cipher.encryption(PASSPHRASE, direction)) {
					Ok((id, connection)) => {
						assert_eq!(key_bytes, cipher.key_bytes());
						return Ok(((listener, id), connection));
					}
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
		socket.send(&buf, transmit.remote);
	}
}

/// Run a connection, dialed or `accepted`, until it ends, and return why. `turn` gets the connection
/// and what it released since the last turn, and returns when it next has something to do.
fn drive(
	socket: &mut Socket,
	connection: &mut Connection,
	mut accepted: Option<Accepted>,
	mut turn: impl FnMut(Instant, &mut Connection, Vec<Bytes>) -> Option<Instant>,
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
				socket.send(datagram, transmit.remote);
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
		let Some((datagram, from)) = socket.recv(wait) else {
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

/// Send `messages` a millisecond apart, then close after `linger`.
fn send_all(
	socket: &mut Socket,
	connection: &mut Connection,
	accepted: Option<Accepted>,
	messages: &[Bytes],
	linger: Duration,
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
					0 => linger,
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

/// Time for the last repairs to arrive, for a peer that shows no progress until it exits.
const LINGER: Duration = LATENCY.saturating_mul(5);

/// Feed `expected` to `peer` once it connects, and receive it all before closing.
fn receive_all(
	socket: &mut Socket,
	connection: &mut Connection,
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
	peer.wait(case);
}

/// Receive until the peer ends its stream.
fn receive_to_end(socket: &mut Socket, connection: &mut Connection, accepted: Option<Accepted>) -> Vec<u8> {
	let mut received = Vec::new();
	let reason = drive(socket, connection, accepted, |_, _, released| {
		received.extend(released.into_iter().flatten());
		None
	});
	assert_eq!(reason, Reason::Shutdown);
	assert!(socket.dropped, "the peer sent too little for the drop");
	received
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
		let mut connection = dial(&socket, remote, cipher.encryption(PASSPHRASE, MediaDirection::Send));
		send_all(&mut socket, &mut connection, None, &messages, LINGER);
		let case = format!("{family:?} {cipher:?}");
		assert_same(&peer.wait(&case).stdout, &expected, &case);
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
		let mut connection = dial(&socket, remote, cipher.encryption(PASSPHRASE, MediaDirection::Receive));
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
		send_all(&mut socket, &mut connection, Some(accepted), &messages, LINGER);
		assert_same(&peer.wait(&case).stdout, &expected, &case);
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
		let mut connection = dial(&socket, remote, cipher.encryption(PASSPHRASE, MediaDirection::Send));
		send_all(&mut socket, &mut connection, None, &messages, Duration::ZERO);
		let case = format!("dialed {cipher:?}");
		assert_same(&peer.wait(&case).stdout, &expected, &case);

		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let peer = Peer::live_transmit(
			&format!(
				"srt://127.0.0.1:{}?mode=caller&latency=200&streamid={PLAY}{}",
				socket.port(),
				cipher.query()
			),
			"file://con",
		);
		let (accepted, mut connection) = accept(&mut socket, cipher, MediaDirection::Send).unwrap();
		send_all(&mut socket, &mut connection, Some(accepted), &messages, Duration::ZERO);
		let case = format!("accepted {cipher:?}");
		assert_same(&peer.wait(&case).stdout, &expected, &case);
	}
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
	let refused = accept(&mut socket, Cipher::Aes(KeySize::AES256), MediaDirection::Receive);
	assert_eq!(refused.err(), Some(CoreRejectReason::Unsecure.into()));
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
	let mut peer = Peer::spawn("srt-live-transmit", &["-a:no", "file://con", &url]);
	peer.wait_polling("refused");
	let refused = accept(&mut socket, Cipher::Clear, MediaDirection::Receive);
	assert_eq!(refused.err(), Some(ServerRejectReason::Forbidden.into()));
	let stderr = String::from_utf8_lossy(&peer.wait("refused").stderr).into_owned();
	assert!(stderr.contains("PREDEFINED:403"), "no refusal reported: {stderr}");
}

/// Aborting a connection a [`Listener`] just accepted refuses libsrt's caller at once, rather than
/// leave it to wait out its 3 s timeout or think it connected.
#[test]
#[ignore = "requires srt-live-transmit"]
fn a_libsrt_caller_reports_an_accepted_connection_aborted_at_once() {
	/// The handshake type of a refusal as `SRT_REJ_CLOSE`.
	const CLOSE: u32 = 1007;
	for cipher in [Cipher::Clear, Cipher::Aes(KeySize::AES128)] {
		let mut socket = Socket::bind(Family::V4, 0.0, 0);
		let url = format!(
			"srt://127.0.0.1:{}?mode=caller&streamid={PUBLISH}{}",
			socket.port(),
			cipher.query()
		);
		let mut peer = Peer::spawn("srt-live-transmit", &["-a:no", "file://con", &url]);
		peer.wait_polling(&format!("{cipher:?}"));
		let (accepted, mut connection) = accept(&mut socket, cipher, MediaDirection::Receive).unwrap();
		let before = socket.sent;
		let aborted = socket.now();
		connection.abort(aborted);
		let reason = drive(&mut socket, &mut connection, Some(accepted), |_, _, _| None);
		assert_eq!(reason, Reason::Aborted);
		assert_eq!(socket.sent - before, 1, "{cipher:?}: only the refusal follows an abort");
		let (at, refusal) = socket.last_sent.clone().unwrap();
		assert_eq!(refusal[..2], [0x80, 0x00], "{cipher:?}: not a handshake: {refusal:?}");
		// The handshake type, after a 16-byte header and five words.
		assert_eq!(refusal[36..40], CLOSE.to_be_bytes(), "{cipher:?}: {refusal:?}");
		let case = format!("{cipher:?}, refused {:?} after the abort", at - aborted);
		let stderr = String::from_utf8_lossy(&peer.wait(&case).stderr).into_owned();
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
		let encryption = passphrase.and_then(|passphrase| cipher.encryption(passphrase, MediaDirection::Send));
		let mut connection = dial(&socket, remote, encryption);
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
	.wait("ffmpeg");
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
	.wait("ffmpeg");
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
		let peer = ffmpeg_sends(&source, &url);
		let (accepted, mut connection) = accept(&mut socket, cipher, MediaDirection::Receive)
			.unwrap_or_else(|reason| panic!("{cipher:?}: {reason}"));
		// FFmpeg remuxes, so the stream is not byte for byte the file; read until it ends.
		let received = receive_to_end(&mut socket, &mut connection, Some(accepted));
		let output = peer.wait(&format!("{cipher:?}"));
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let file = dir.join("received.ts");
		std::fs::write(&file, &received).unwrap();
		assert_frames_begin(&file, &source, &format!("{cipher:?}"));
		assert!(received.len() >= expected.len() / 2);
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
		let mut connection = dial(&socket, remote, cipher.encryption(PASSPHRASE, MediaDirection::Send));
		send_all(&mut socket, &mut connection, None, &messages, LINGER);
		let output = peer.wait(&format!("{cipher:?}"));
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
		let peer = ffmpeg_sends(&source, &url);
		let mut socket = Socket::bind(Family::V4, LOSS, seed).drop_data(DROPPED);
		let remote = SocketAddr::new(Family::V4.loopback(), port);
		let mut connection = dial(&socket, remote, cipher.encryption(PASSPHRASE, MediaDirection::Receive));
		let received = receive_to_end(&mut socket, &mut connection, None);
		let output = peer.wait(&format!("{cipher:?}"));
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		let file = dir.join("received.ts");
		std::fs::write(&file, &received).unwrap();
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
		let (accepted, mut connection) =
			accept(&mut socket, cipher, MediaDirection::Send).unwrap_or_else(|reason| panic!("{cipher:?}: {reason}"));
		send_all(&mut socket, &mut connection, Some(accepted), &messages, LINGER);
		let output = peer.wait(&format!("{cipher:?}"));
		assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
		assert_eq!(frames(&received), frames(&source), "{cipher:?}");
	}
}
