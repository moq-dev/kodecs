//! Test support, enabled by the `fuzz` feature: the fuzz target bodies and their seeds, and
//! [`with_key_refresh`] for the interop tests.
//!
//! The targets below take a peer's datagrams, which `records` frames with the gap before each and
//! the address it came from, and fails on a panic, on a buffer that escapes its own capacity or
//! ordering, or on anything sent back that does not parse.
//!
//! - `srt_packet`: the datagram parser, and a parsed packet reparses unchanged once serialized.
//! - `srt_connection`: an open [`Connection`] that sends or receives media.
//! - `srt_listener`: a [`Listener`] whose driver answers each caller as the input says, with the
//!   connections it opens.
//! - `srt_caller`: a [`Connection`] dialing a listener.
//!
//! Two more take one part of a datagram, deeper than a mutated handshake or a wrapped key gets:
//!
//! - `srt_access`: a stream ID, read as an access control list.
//! - `srt_key_refresh`: key material from a peer that knows the passphrase.
//!
//! The bodies live here rather than in `fuzz/fuzz_targets/` so the tests below replay them on
//! stable, and so they can reach crate-private state.
//!
//! It tracks the crate's internals, so it can change in any release. See `fuzz/README.md` for
//! the workflow.

use std::{collections::HashMap, mem, net::SocketAddr, time::Duration};

use bytes::Bytes;

use crate::{
	AcceptError, Config, Connection, ConnectionId, Dial, Encryption, Event, Instant, KeySize, Listener, ListenerEvent,
	MediaDirection, Passphrase, Reason, Received, StreamId,
	access::{
		AccessControlEntry, AccessControlList, ParseAccessControlEntryError, ServerRejectReason,
		StandardAccessControlEntry,
	},
	connection::{ConnectionSettings, Opened},
	options::{MAX_LATENCY, PacketCount, PacketSize},
	packet::{
		Acknowledgement, CompressedLossList, ControlPacket, ControlTypes, DataEncryption, DataPacket,
		HandshakeControlInfo, MsgNumber, Packet, PacketLocation, SeqNumber, ShakeType, SocketId, TimeStamp,
	},
	protocol::{encryption::stream, time::TimeBase},
	rng::Rng,
	settings::CipherSettings,
};

/// `config` with this side's keys changed every `period` packets, and announced `pre_announcement`
/// packets ahead, so a short session changes them several times.
///
/// Panics unless the announcement fits in half of a period.
pub fn with_key_refresh(config: Config, period: usize, pre_announcement: usize) -> Config {
	config.with_key_refresh(period, pre_announcement)
}

/// One fuzz target body: it returns whether the input got past its framing, or for the
/// listener, whether it opened a connection.
pub type Target = fn(&[u8]) -> bool;

/// Every target, keyed by the name of its `fuzz_targets/<name>.rs` shim.
pub const TARGETS: &[(&str, Target)] = &[
	("srt_packet", packet),
	("srt_connection", connection),
	("srt_listener", listener),
	("srt_caller", caller),
	("srt_access", access),
	("srt_key_refresh", key_refresh),
];

/// Bit 0 of a target's flags byte: encrypt the connection, or give the listener or caller a
/// passphrase.
pub const ENCRYPTED: u8 = 1;
/// Bit 1 of a target's flags byte: rewrite the identifiers a real peer would have learned (the
/// destination socket id, and a conclusion's SYN cookie) to the ones this side handed out, so a
/// captured session reaches the state machine instead of being dropped as unsolicited.
pub const ADAPT: u8 = 2;
/// Bit 2 of a connection's or caller's flags byte: with [`ENCRYPTED`], it receives the media
/// while its peer sends it and rotates the keys, where otherwise it does both itself.
pub const RECEIVE: u8 = 4;
/// Bit 2 of a listener's flags byte: hold it to one waiting caller and two accepted ones, so a few
/// callers reach both limits.
pub const LIMITED: u8 = 4;
/// Bit 3 varies the repair and segmentation limits on every record, including zero.
pub const BUDGET: u8 = 8;
/// The top bit of a caller's record port: the datagram arrives only once the caller's next handshake
/// retransmission, or its timeout, comes due.
pub const RETRANSMIT: u8 = 0x80;

/// The addresses a listener's peers send from, picked by a record's port byte.
pub const PEERS: u16 = 4;
/// The datagrams one [`Connection::poll_transmit`] may join.
const MAX_DATAGRAMS: usize = 8;
/// What a connection submits to send: small, since its content never matters here.
const PAYLOAD: Bytes = Bytes::from_static(&[0x47; 188]);
/// What the peer of a generated session submits each tick: smaller, so its seeds stay short.
const PEER_PAYLOAD: Bytes = Bytes::from_static(&[0x47; 16]);
/// The time between a generated session's exchanges.
const TICK: Duration = Duration::from_millis(10);
/// The IPv4, UDP, and SRT header bytes a handshake's MSS includes.
const HEADERS: u64 = 20 + 8 + 16;
/// The smallest payload a handshake can negotiate: libsrt's smallest MSS, 76 bytes, less
/// [`HEADERS`].
const MIN_PAYLOAD: u64 = 76 - HEADERS;

/// One datagram from a peer.
#[derive(Debug)]
struct Record<'a> {
	/// Which peer address sent it.
	port: u8,
	/// The time since the previous record.
	gap: Duration,
	bytes: &'a [u8],
}

/// Split `input` into records: a port byte, the gap in units of 100µs (u16, big-endian), the
/// length (u16, big-endian), and that many bytes, of which the last record may have fewer.
fn records(mut input: &[u8]) -> impl Iterator<Item = Record<'_>> {
	std::iter::from_fn(move || {
		let [port, gap0, gap1, len0, len1, rest @ ..] = input else {
			return None;
		};
		let length = usize::from(u16::from_be_bytes([*len0, *len1])).min(rest.len());
		let (bytes, rest) = rest.split_at(length);
		input = rest;
		Some(Record {
			port: *port,
			gap: Duration::from_micros(100 * u64::from(u16::from_be_bytes([*gap0, *gap1]))),
			bytes,
		})
	})
}

/// The media direction `flags` key a connection for, if [`ENCRYPTED`].
fn encryption(flags: u8) -> Option<MediaDirection> {
	(flags & ENCRYPTED != 0).then_some(match flags & RECEIVE {
		0 => MediaDirection::Send,
		_ => MediaDirection::Receive,
	})
}

/// A datagram parsed, as IPv4 or as IPv6 by the first byte, then serialized and parsed again.
/// Returns whether it parsed.
pub fn packet(data: &[u8]) -> bool {
	let Some((&flags, mut datagram)) = data.split_first() else {
		return false;
	};
	let ipv6 = flags & 1 == 1;
	let Ok(packet) = Packet::parse(&mut datagram, ipv6) else {
		return false;
	};
	// A peer's packet can carry what this side only parses to refuse, such as an unsupported
	// handshake extension, so serializing it is lossy once and exact after that.
	let bytes = serialize(&packet);
	let reparsed = Packet::parse(&mut &bytes[..], ipv6).expect("a parsed packet reparses once serialized");
	assert_eq!(serialize(&reparsed), bytes, "{packet:?} reserialized as {reparsed:?}");
	true
}

/// A peer's datagrams to an open connection.
///
/// A flags byte ([`ENCRYPTED`], [`RECEIVE`], [`ADAPT`]), the initial sequence number (u32,
/// big-endian), and how many payloads to submit before each record, then `records`; a port
/// byte other than 0 sends from a stranger's address. A connection that sends media submits 20
/// payloads before the first record. Encrypted, the side sending media rotates keys every 16
/// packets.
pub fn connection(data: &[u8]) -> bool {
	let Some((mut run, input)) = ConnectionRun::open(data) else {
		return false;
	};
	for record in records(input) {
		run.step(&record);
	}
	true
}

/// An open connection a target hands records to.
struct ConnectionRun {
	connection: Connection,
	/// The direction it carries media in, if encrypted.
	encrypted: Option<MediaDirection>,
	adapt: bool,
	vary_limits: bool,
	/// How many payloads it submits before each record.
	burst: u8,
	now: Instant,
}

impl ConnectionRun {
	/// The connection a `srt_connection` input's header opens, and the records after it.
	fn open(data: &[u8]) -> Option<(Self, &[u8])> {
		let [flags, s0, s1, s2, s3, burst, input @ ..] = data else {
			return None;
		};
		let init_seq_num = SeqNumber::new_truncate(u32::from_be_bytes([*s0, *s1, *s2, *s3]));
		let opened = open_connection(encryption(*flags), init_seq_num);
		let mut run = Self::new(*flags, Connection::opened(start(), None, opened), *burst);
		for _ in 0..20 {
			run.submit();
		}
		Some((run, input))
	}

	/// `connection` driven as `flags` say.
	fn new(flags: u8, connection: Connection, burst: u8) -> Self {
		Self {
			connection,
			encrypted: encryption(flags),
			adapt: flags & ADAPT != 0,
			vary_limits: flags & BUDGET != 0,
			burst,
			now: start(),
		}
	}

	/// Submit a payload, which one that receives encrypted media refuses.
	fn submit(&mut self) {
		let sent = self.connection.send(self.now, self.now, PAYLOAD);
		if self.encrypted == Some(MediaDirection::Receive) {
			assert!(sent.is_err(), "a receiving connection took media to send");
		}
	}

	/// Hand the connection one record, from its peer at port 0 or else a stranger, and return
	/// what it sent.
	fn step(&mut self, record: &Record) -> Vec<Packet> {
		self.now = self.now.saturating_add(record.gap);
		let now = self.now;
		for _ in 0..self.burst {
			self.submit();
		}
		let mut datagram = record.bytes.to_vec();
		let settings = self.connection.engine().settings();
		if self.adapt {
			adapt(&mut datagram, Some(settings.local_sockid), None);
		}
		let from = match record.port {
			0 => settings.remote,
			port => stranger(port),
		};
		self.connection.handle(now, Received::new(from, None, &datagram[..]));
		let (budget, max) = if self.vary_limits {
			// Keep the whole datagram and address available to the protocol.
			// The low byte of the gap selects a repair allowance, the high
			// byte selects the batch size (zero requests one datagram).
			let ticks = record.gap.as_micros() / 100;
			((ticks & 0xff) as u64, (ticks >> 8) as usize)
		} else {
			(u64::MAX, MAX_DATAGRAMS)
		};
		drive(&mut self.connection, now, self.encrypted, budget, max).0
	}
}

/// A peer's datagrams to a listener, from one of [`PEERS`] addresses, whose driver hands what it is
/// given to the connections it accepts.
///
/// A flags byte ([`ENCRYPTED`] accepts callers under a passphrase, [`ADAPT`], [`LIMITED`]), then
/// `records`. A
/// record's port byte, past its address, picks how the driver answers a caller it asks for: accept,
/// reject, ignore, or drop. Returns whether it opened a connection.
pub fn listener(data: &[u8]) -> bool {
	let Some((&flags, input)) = data.split_first() else {
		return false;
	};
	let mut server = Server::new(encryption(flags & ENCRYPTED));
	if flags & LIMITED != 0 {
		server.listener.set_max_waiting(1);
		server.listener.set_max_accepted(2);
	}
	let mut now = start();
	for record in records(input) {
		now = now.saturating_add(record.gap);
		let from = SocketAddr::from(([127, 0, 0, 1], 9000 + u16::from(record.port) % PEERS));
		let mut datagram = record.bytes.to_vec();
		if flags & ADAPT != 0
			&& let Some(peer) = server.peers.get(&from)
		{
			adapt(&mut datagram, peer.socket, peer.cookie);
		}
		server.handle(now, from, &datagram, u16::from(record.port) / PEERS % 4);
		server.drive(now);
	}
	server.accepted > 0
}

/// What the most recent caller at an address learned from the listener.
#[derive(Default)]
struct Peer {
	cookie: Option<[u8; 4]>,
	socket: Option<SocketId>,
}

impl Peer {
	/// Take what a caller learns from the listener's handshake responses.
	fn learn(&mut self, bytes: &[u8]) {
		if bytes.len() >= 48 && bytes[..2] == [0x80, 0] {
			match bytes[36..40] {
				[0, 0, 0, 1] => self.cookie = Some(bytes[44..48].try_into().unwrap()),
				[0xff, 0xff, 0xff, 0xff] => self.socket = Some(socket_id(&bytes[40..44])),
				_ => {}
			}
		}
	}
}

/// A [`Listener`] and the connections its driver holds.
struct Server {
	listener: Listener,
	/// The direction its connections carry media in, if encrypted.
	encrypted: Option<MediaDirection>,
	connections: HashMap<ConnectionId, Connection>,
	peers: HashMap<SocketAddr, Peer>,
	/// How many callers it accepted.
	accepted: usize,
}

impl Server {
	fn new(encrypted: Option<MediaDirection>) -> Self {
		Self {
			listener: Listener::new(start(), &config(), fixed_seed()),
			encrypted,
			connections: HashMap::new(),
			peers: HashMap::new(),
			accepted: 0,
		}
	}

	/// Take a datagram `from` a peer, answering a caller it asks for by `answer`: accept, reject,
	/// ignore, or else drop. Returns what the listener itself sends back.
	fn handle(&mut self, now: Instant, from: SocketAddr, datagram: &[u8], answer: u16) -> Vec<Packet> {
		match self.listener.handle(now, Received::new(from, None, datagram)) {
			Some(ListenerEvent::Incoming(incoming)) => {
				assert_eq!(incoming.remote(), from);
				match answer {
					0 => match self.listener.accept(now, incoming, self.encrypted.map(keys)) {
						Ok((id, connection)) => {
							self.accepted += 1;
							assert!(self.connections.insert(id, connection).is_none(), "{id:?} opened twice");
						}
						Err(AcceptError::Refused(_)) => {}
						Err(error) => panic!("{error}"),
					},
					1 => self.listener.reject(incoming, ServerRejectReason::Forbidden.into()),
					2 => self.listener.ignore(incoming),
					_ => drop(incoming),
				}
			}
			Some(ListenerEvent::Connection(id, received)) => {
				let connection = self.connections.get_mut(&id);
				connection
					.expect("a packet for a removed connection")
					.handle(now, received);
			}
			None => {}
		}
		let mut sent = Vec::new();
		let mut buf = Vec::new();
		while let Some(transmit) = self.listener.poll_transmit(&mut buf) {
			assert_eq!(transmit.remote, from, "answered someone else");
			self.peers.entry(from).or_default().learn(&buf);
			sent.push(wire(&buf));
		}
		sent
	}

	/// Run every timer, and return what the connections send.
	fn drive(&mut self, now: Instant) -> Vec<Packet> {
		let mut sent = Vec::new();
		self.connections.retain(|id, connection| {
			let (packets, open) = drive(connection, now, self.encrypted, u64::MAX, MAX_DATAGRAMS);
			for packet in &packets {
				let peer = self.peers.entry(connection.engine().settings().remote).or_default();
				peer.learn(&serialize(packet));
			}
			sent.extend(packets);
			if !open {
				self.listener.remove(*id);
			}
			open
		});
		self.listener.handle_timeout(now);
		self.listener.assert_bounded();
		assert!(self.listener.poll_timeout().is_none_or(|at| at > now), "it spins");
		sent
	}
}

/// A listener's datagrams to a caller dialing it, then to the connection it opens.
///
/// A flags byte ([`ENCRYPTED`] gives the caller a passphrase, [`RECEIVE`], [`BUDGET`], and [`ADAPT`],
/// which also points a handshake at the caller's initial sequence number, as a listener's response
/// must), then `records`. A port byte is the listener at 0 or else a stranger, plus
/// [`RETRANSMIT`]. Returns whether the caller got as far as its conclusion.
pub fn caller(data: &[u8]) -> bool {
	let Some((&flags, input)) = data.split_first() else {
		return false;
	};
	let (mut caller, _) = CallerRun::new(flags);
	for record in records(input) {
		caller.step(&record);
	}
	caller.concluded
}

/// A stream ID, as the bytes a caller sends. Returns whether it is an access control list.
///
/// A list prints back exactly as it came, each entry survives its standard form, and `Debug` shows
/// none of the values.
pub fn access(data: &[u8]) -> bool {
	let Ok(stream_id) = StreamId::try_from(data.to_vec()) else {
		assert!(data.len() > 512 || std::str::from_utf8(data).is_err());
		return false;
	};
	assert_eq!(format!("{stream_id:?}"), "StreamId([redacted])");
	let entries = stream_id.strip_prefix("#!::");
	let list = match stream_id.parse::<AccessControlList>() {
		Ok(list) => list,
		Err(ParseAccessControlEntryError::WrongStart) => {
			assert_eq!(entries, None);
			return false;
		}
		Err(ParseAccessControlEntryError::NoValue) => {
			let mut entries = entries.expect("a list").split(',');
			assert!(entries.any(|entry| !entry.contains('=')), "every entry has a value");
			return false;
		}
	};
	assert_eq!(list.to_string(), *stream_id);

	let blank = |entry: &AccessControlEntry| AccessControlEntry {
		key: entry.key.clone(),
		value: String::new(),
	};
	let blanked = AccessControlList(list.0.iter().map(blank).collect());
	assert_eq!(format!("{list:?}"), format!("{blanked:?}"), "a value shows");
	for entry in list.0 {
		let text = entry.to_string();
		assert!(
			!entry.key.contains('='),
			"{} split past the first equals sign",
			entry.key
		);
		if let Ok(standard) = StandardAccessControlEntry::try_from(entry) {
			assert_eq!(standard.to_string(), text);
			assert_eq!(AccessControlEntry::from(standard).to_string(), text);
		}
	}
	true
}

/// A peer that knows the passphrase refreshing a receiver's keys.
///
/// A byte picks the key size, then each announcement is a control byte and two operands, `a` and `b`.
/// The control byte's low two bits pick the keys sent, the even one repeating `a` and the odd one
/// `b`, and the next three what is wrong with them: a corrupted wrap (4), another salt (5), another
/// key size (6), or, for 7, `a` bytes that follow are the key material as it arrives. Anything else
/// is genuine. Returns whether the receiver took any.
///
/// Its keys match a model that remembers every replaced key outright, and a refusal changes nothing.
pub fn key_refresh(data: &[u8]) -> bool {
	stream::fuzz::refresh(data)
}

/// Where a call stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
	Dialing,
	Connected,
	/// Refused, failed, or timed out.
	Ended,
}

/// A caller a target hands records to.
struct CallerRun {
	run: ConnectionRun,
	phase: Phase,
	/// Whether it sent its conclusion.
	concluded: bool,
	local_sockid: SocketId,
	init_seq_num: SeqNumber,
	/// The handshake it last sent, which it retransmits until answered (a conclusion re-stamped).
	handshake: Packet,
	/// When it first sent `handshake`.
	handshake_at: Instant,
}

impl CallerRun {
	/// A caller `flags` configure dialing [`server`], and the induction it sends first.
	fn new(flags: u8) -> (Self, Packet) {
		let dial = Dial {
			remote: server(),
			local: Some(peer().ip()),
			stream_id: Some("live".parse().expect("a short stream id")),
			encryption: encryption(flags).map(keys),
		};
		let mut connection = Connection::dial(start(), dial, &config(), fixed_seed());
		let induction = transmit(&mut connection, start()).expect("it calls at once");
		let shake = handshake(&induction).expect("with a handshake");
		assert_eq!(shake.shake_type, ShakeType::Induction);
		let caller = Self {
			phase: Phase::Dialing,
			concluded: false,
			local_sockid: shake.socket_id,
			init_seq_num: shake.init_seq_num,
			handshake: induction.clone(),
			handshake_at: start(),
			run: ConnectionRun::new(flags, connection, 1),
		};
		(caller, induction)
	}

	/// Hand the caller one record and return what it sent.
	///
	/// Panics if a stranger's datagram moves the handshake on, if one that changes nothing
	/// changes what it retransmits, if its conclusion does not echo the listener's cookie, or if
	/// it connects other than as configured.
	fn step(&mut self, record: &Record) -> Vec<Packet> {
		match self.phase {
			Phase::Connected => return self.run.step(record),
			Phase::Ended => return Vec::new(),
			Phase::Dialing => {}
		}
		let mut now = self.run.now.saturating_add(record.gap);
		if record.port & RETRANSMIT != 0 {
			now = now.max(self.run.connection.poll_timeout().expect("a call has a deadline"));
		}
		self.run.now = now;
		let connection = &mut self.run.connection;
		connection.handle_timeout(now);
		let mut sent = Vec::from_iter(transmit(connection, now));
		if let Some(event) = connection.poll_event() {
			assert_eq!(event, Event::Closed(Reason::Timeout));
			self.phase = Phase::Ended;
			return sent;
		}
		for packet in &sent {
			let mut expected = self.handshake.clone();
			if let Packet::Control(control) = &mut expected
				&& self.concluded
			{
				control.timestamp = control.timestamp + (now - self.handshake_at);
			}
			assert!(*packet == expected, "retransmits {packet:?}, not {expected:?}");
		}

		let from = match record.port & !RETRANSMIT {
			0 => server(),
			port => stranger(port),
		};
		let mut datagram = record.bytes.to_vec();
		if self.run.adapt {
			adapt_to_caller(&mut datagram, self.local_sockid, self.init_seq_num);
		}
		let received = Received::new(from, None, &datagram[..]);
		let answered = received.packet.as_ref().ok().and_then(handshake).cloned();
		connection.handle(now, received);
		if let Some(conclusion) = transmit(connection, now) {
			assert_eq!(from, server(), "concluded with a stranger");
			assert!(!self.concluded, "concluded twice");
			let shake = handshake(&conclusion).expect("answers with a handshake");
			assert_eq!(
				(
					shake.shake_type,
					shake.socket_id,
					shake.init_seq_num,
					Some(shake.syn_cookie)
				),
				(
					ShakeType::Conclusion,
					self.local_sockid,
					self.init_seq_num,
					answered.map(|shake| shake.syn_cookie)
				),
				"its conclusion does not echo the induction response"
			);
			assert_eq!(conclusion.dest_sockid(), SocketId(0));
			self.concluded = true;
			self.handshake = conclusion.clone();
			self.handshake_at = now;
			sent.push(conclusion);
		}
		if let Some(event) = connection.poll_event() {
			assert_eq!(from, server(), "a stranger ended the handshake: {event:?}");
			assert!(self.concluded, "{event:?} before it concluded");
			match event {
				Event::Connected(_) => {
					self.check();
					self.phase = Phase::Connected;
				}
				Event::Closed(Reason::Refused(_) | Reason::Handshake(_)) => self.phase = Phase::Ended,
				Event::Closed(reason) => panic!("a datagram ended the call: {reason}"),
			}
		}
		sent
	}

	/// Panics unless the connection is what this caller asked for, whatever the listener answered:
	/// keyed in its direction, and with sizes and latencies within its own settings and the
	/// wire's range.
	fn check(&self) {
		let engine = self.run.connection.engine();
		let (settings, ours) = (engine.settings(), config().settings(None));
		let direction = engine.stream_keys().map(|_| match engine.is_receive_only() {
			true => MediaDirection::Receive,
			false => MediaDirection::Send,
		});
		assert_eq!(direction, self.run.encrypted, "connected without the keys asked for");
		assert_eq!((settings.remote, settings.local_sockid), (server(), self.local_sockid));
		assert!(
			(1..=ours.max_flow_size.0).contains(&settings.max_flow_size.0),
			"a flight window of {:?}",
			settings.max_flow_size
		);
		assert!(
			(MIN_PAYLOAD..=ours.max_payload_size.0).contains(&settings.max_payload_size.0)
				&& settings.max_payload_size.0 <= settings.max_recv_payload_size.0
				&& settings.max_recv_payload_size.0 + HEADERS <= ours.max_segment_size.0,
			"payloads of {:?} sent and {:?} received",
			settings.max_payload_size,
			settings.max_recv_payload_size
		);
		for (latency, own) in [
			(settings.send_tsbpd_latency, ours.send_latency),
			(settings.recv_tsbpd_latency, ours.recv_latency),
		] {
			assert!((own..=MAX_LATENCY).contains(&latency), "a latency of {latency:?}");
		}
		assert_eq!(settings.socket_start_time, self.handshake_at);
		assert_eq!(settings.peer_last_seen, self.run.now);
	}
}

/// Run a connection's timers, send everything it has, release what it holds, and check its
/// buffers, that it sends media only as `encrypted` allows, and that repairs stay within `budget`
/// payload bytes. Returns what it sent and whether it is still open.
fn drive(
	connection: &mut Connection,
	now: Instant,
	encrypted: Option<MediaDirection>,
	mut budget: u64,
	max_datagrams: usize,
) -> (Vec<Packet>, bool) {
	let mut sent = Vec::new();
	let mut buf = Vec::new();
	let mut open = true;
	// One deadline can arm another as it passes, but no more than that.
	for turn in 0.. {
		assert!(turn < 4, "it spins");
		connection.handle_timeout(now);
		while let Some(transmit) = connection.poll_transmit(now, budget, max_datagrams, &mut buf) {
			let datagrams = buf.chunks(transmit.segment_size.unwrap_or(buf.len()));
			assert_eq!(datagrams.len() > 1, transmit.segment_size.is_some());
			assert!(
				datagrams.len() <= max_datagrams.max(1),
				"joined {} datagrams",
				datagrams.len()
			);
			let mut repaired = 0;
			for packet in datagrams.map(wire) {
				if let Packet::Data(data) = &packet {
					if data.retransmitted {
						repaired += data.payload.len() as u64;
					}
					match encrypted {
						Some(MediaDirection::Receive) => panic!("a receiving connection sent media: {packet:?}"),
						Some(MediaDirection::Send) => {
							assert_ne!(data.encryption, DataEncryption::None, "sent plaintext media")
						}
						None => assert_eq!(data.encryption, DataEncryption::None, "encrypted without keys"),
					}
				}
				sent.push(packet);
			}
			assert_eq!(transmit.retransmitted, repaired);
			budget = budget.checked_sub(repaired).expect("repairs past the budget");
		}
		while connection.poll_recv(now).is_some() {}
		connection.assert_bounded();
		while let Some(event) = connection.poll_event() {
			assert!(open, "{event:?} after it closed");
			open = !matches!(event, Event::Closed(_));
		}
		if connection.poll_timeout().is_none_or(|at| at > now) {
			break;
		}
	}
	(sent, open)
}

/// The one datagram `connection` has to send at `now`, if it has any.
fn transmit(connection: &mut Connection, now: Instant) -> Option<Packet> {
	let mut buf = Vec::new();
	let sent = connection.poll_transmit(now, 0, 1, &mut buf)?;
	assert_eq!(sent.remote, server());
	Some(wire(&buf))
}

fn handshake(packet: &Packet) -> Option<&HandshakeControlInfo> {
	match packet {
		Packet::Control(control) => match &control.control_type {
			ControlTypes::Handshake(shake) => Some(shake),
			_ => None,
		},
		_ => None,
	}
}

/// The packet in `datagram`, one this crate sent, checking that it serializes back unchanged.
fn wire(datagram: &[u8]) -> Packet {
	let packet = Packet::parse(&mut &datagram[..], false).expect("sent a packet that does not parse");
	assert_eq!(serialize(&packet), datagram, "sent something other than {packet:?}");
	packet
}

/// Point `datagram` at the `socket` and `cookie` a peer would have learned: every datagram but
/// a handshake goes to the socket, and a conclusion echoes the cookie.
fn adapt(datagram: &mut [u8], socket: Option<SocketId>, cookie: Option<[u8; 4]>) {
	if datagram.len() < 16 {
		return;
	}
	if datagram[..2] != [0x80, 0] {
		if let Some(socket) = socket {
			datagram[12..16].copy_from_slice(&socket.0.to_be_bytes());
		}
	} else if datagram.len() >= 48
		&& datagram[36..40] == [0xff; 4]
		&& let Some(cookie) = cookie
	{
		datagram[44..48].copy_from_slice(&cookie);
	}
}

/// Point a listener's `datagram` at a caller: its socket id, and for a handshake, the initial
/// sequence number a response repeats.
fn adapt_to_caller(datagram: &mut [u8], socket: SocketId, init_seq_num: SeqNumber) {
	if datagram.len() >= 16 {
		datagram[12..16].copy_from_slice(&socket.0.to_be_bytes());
	}
	if datagram.len() >= 28 && datagram[..2] == [0x80, 0] {
		datagram[24..28].copy_from_slice(&init_seq_num.as_raw().to_be_bytes());
	}
}

fn socket_id(bytes: &[u8]) -> SocketId {
	SocketId(u32::from_be_bytes(bytes.try_into().unwrap()))
}

/// The address a fuzzed connection's peer and a fuzzed caller send from.
fn peer() -> SocketAddr {
	([127, 0, 0, 1], 9000).into()
}

/// The address a fuzzed listener listens at, and a fuzzed caller dials.
fn server() -> SocketAddr {
	([127, 0, 0, 1], 9001).into()
}

/// The address a record's nonzero `port` picks for a stranger.
fn stranger(port: u8) -> SocketAddr {
	([127, 0, 0, 2], u16::from(port)).into()
}

/// The seed that reproduces the handshakes in the fuzz corpus.
pub(crate) fn fixed_seed() -> [u8; 32] {
	use rand::{Rng, SeedableRng};
	let mut rng = chacha20::ChaCha12Rng::seed_from_u64(0);
	let mut seed = [0; 32];
	rng.fill_bytes(&mut seed);
	seed
}

pub(crate) fn start() -> Instant {
	Instant::from_elapsed(Duration::from_secs(60))
}

/// The keys a fuzzed connection carries media in `direction` under. The seeds were captured with this
/// passphrase.
pub(crate) fn keys(direction: MediaDirection) -> Encryption {
	Encryption {
		direction,
		key_size: KeySize::AES128,
		passphrase: Passphrase::try_from("a passphrase".to_string()).unwrap(),
	}
}

/// libsrt's defaults, but for a key refresh every 16 packets, announced 4 ahead, so a short input
/// reaches several where libsrt's own waits 2^24 packets.
fn config() -> Config {
	Config::default().with_key_refresh(16, 4)
}

/// The keys of a fuzzed connection carrying media in `direction`: a sender's drawn from
/// [`fixed_seed`], or a receiver's copy of them.
fn cipher(direction: MediaDirection) -> CipherSettings {
	let refresh = config().settings(None).key_refresh;
	let rng = &mut Rng::from_seed(fixed_seed());
	let sender = CipherSettings::new_random(&keys(MediaDirection::Send), &refresh, rng);
	match direction {
		MediaDirection::Send => sender,
		MediaDirection::Receive => {
			let material = sender.wrap_keying_material().expect("fresh keys wrap");
			let rng = &mut Rng::from_seed(fixed_seed());
			CipherSettings::new(&keys(direction), &refresh, &material, rng).expect("a sender's own keys unwrap")
		}
	}
}

/// A connection with libsrt's defaults, as a listener at [`peer`] would open it, keyed for
/// `encrypted` media.
pub(crate) fn open_connection(encrypted: Option<MediaDirection>, init_seq_num: SeqNumber) -> Opened {
	Opened {
		settings: ConnectionSettings {
			remote: peer(),
			remote_sockid: SocketId(1),
			local_sockid: SocketId(2),
			peer_last_seen: start(),
			peer_too_late_packet_drop: true,
			socket_start_time: start(),
			peer_clock: TimeBase::new(start()),
			rtt: Duration::from_millis(100),
			init_seq_num,
			max_payload_size: PacketSize(1316),
			max_recv_payload_size: PacketSize(1456),
			max_flow_size: PacketCount(8192),
			send_tsbpd_latency: Duration::from_millis(120),
			recv_tsbpd_latency: Duration::from_millis(120),
			recv_buffer_size: PacketCount(8192),
			send_buffer_size: PacketCount(8192),
			peer_idle_timeout: Duration::from_secs(5),
			too_late_packet_drop: true,
		},
		cipher: encrypted.map(cipher),
		response: None,
	}
}

/// One input to start a target from.
pub struct Seed {
	/// The target it feeds, a key of [`TARGETS`].
	pub target: &'static str,
	/// The input, flags included.
	pub data: Vec<u8>,
}

/// A libsrt session as `records`, port 0 from the caller and 1 from the listener.
/// `src/fuzz/captures/README.md` says how they were recorded; they sit under `src/` because the
/// published crate leaves out the nested `fuzz/` package.
const CAPTURES: &[(u8, &[u8])] = &[
	(0, include_bytes!("fuzz/captures/plain.bin")),
	(ENCRYPTED, include_bytes!("fuzz/captures/encrypted.bin")),
];

/// The generated `srt_connection` sessions, by flags and burst: encrypted media each way, so
/// one side rotates keys and the other takes its rotations.
const CONNECTION_SESSIONS: [(u8, u8); 2] = [(ENCRYPTED | ADAPT, 1), (ENCRYPTED | RECEIVE | ADAPT, 0)];

/// The generated `srt_caller` sessions, by the caller's flags and the listener's encryption:
/// plain, encrypted media each way, and refused for lacking the listener's passphrase.
const CALLER_SESSIONS: [(u8, Option<MediaDirection>); 4] = [
	(ADAPT, None),
	(ENCRYPTED | ADAPT, Some(MediaDirection::Receive)),
	(ENCRYPTED | RECEIVE | ADAPT, Some(MediaDirection::Send)),
	(ADAPT, Some(MediaDirection::Send)),
];

/// The starting corpus: every captured datagram; each capture's caller side through a listener,
/// and into a connection as a receiver; its listener side into a connection as the sender, and
/// into a caller; sessions with this crate's own peers, encrypted connections rotating keys and
/// callers dialing listeners; and acknowledgements, losses, and drops across the sequence number
/// wrap.
pub fn seeds() -> Vec<Seed> {
	let mut seeds = Vec::new();
	for (flags, capture) in CAPTURES {
		let records: Vec<_> = records(capture).collect();
		// The caller's initial sequence number, from its handshake.
		let isn = records
			.iter()
			.find(|record| record.port == 0 && record.bytes.len() >= 28 && record.bytes[..2] == [0x80, 0])
			.map(|record| &record.bytes[24..28])
			.expect("the capture has a caller handshake");
		let from = |port: u8, handshake: bool| {
			records
				.iter()
				.filter(move |record| record.port == port && (record.bytes[..2] == [0x80, 0]) == handshake)
		};

		for record in &records {
			let mut data = vec![0];
			data.extend_from_slice(record.bytes);
			seeds.push(Seed {
				target: "srt_packet",
				data,
			});
		}

		for (port, target, flags) in [(0, "srt_listener", flags | ADAPT), (1, "srt_caller", flags | ADAPT)] {
			seeds.push(Seed {
				target,
				data: capture_side(flags, capture, port),
			});
		}

		// A connection keys its own cipher, so only the plain capture decrypts.
		if *flags == 0 {
			for (port, burst) in [(0, 0), (1, 2)] {
				let mut data = vec![ADAPT];
				data.extend_from_slice(isn);
				data.push(burst);
				for record in from(port, false) {
					encode(&mut data, 0, record.gap, record.bytes);
				}
				seeds.push(Seed {
					target: "srt_connection",
					data,
				});
			}
		}
	}

	for (flags, _) in CAPTURES {
		seeds.push(Seed {
			target: "srt_listener",
			data: crowd(flags | ADAPT | LIMITED),
		});
	}
	for stream_id in [
		"#!::u=admin,r=bluesbrothers1_hi",
		"#!::h=example.com,s=a=b,t=stream,m=publish",
		"#!::t=file,m=bidirectional,token=",
	] {
		seeds.push(Seed {
			target: "srt_access",
			data: stream_id.into(),
		});
	}
	for data in stream::fuzz::seeds() {
		seeds.push(Seed {
			target: "srt_key_refresh",
			data,
		});
	}
	for (flags, burst) in CONNECTION_SESSIONS {
		seeds.push(Seed {
			target: "srt_connection",
			data: connection_session(flags, burst),
		});
	}
	for (flags, listener) in CALLER_SESSIONS {
		seeds.push(Seed {
			target: "srt_caller",
			data: caller_session(flags, listener),
		});
	}

	// Sequence numbers that wrap ten packets into the connection's data.
	let isn = SeqNumber::new_truncate(u32::MAX - 9);
	let tick = Duration::from_millis(10);
	let control = |control_type| {
		Packet::from(ControlPacket {
			timestamp: TimeStamp::from_micros(0),
			dest_sockid: SocketId(2),
			control_type,
		})
	};
	let lost = |range: std::ops::Range<u32>| CompressedLossList::from(isn + range.start..isn + range.end);
	let drop = |first, last| ControlTypes::DropRequest {
		msg_to_drop: MsgNumber(0),
		first: isn + first,
		last: isn + last,
	};

	// The sender: a loss straddling the wrap, an acknowledgement inside it, and one past what
	// was sent, both with every repair paid for and with one a turn.
	for flags in [ADAPT, ADAPT | BUDGET] {
		let mut sender = vec![flags];
		sender.extend_from_slice(&isn.as_raw().to_be_bytes());
		sender.push(1);
		// Let the initial burst pace onto the wire so the first NAK hits packets in flight.
		encode(&mut sender, 0, Duration::from_millis(20), &[]);
		for control_type in [
			ControlTypes::Nak(lost(5..15)),
			ControlTypes::Ack(Acknowledgement::Lite(isn + 12)),
			ControlTypes::Nak(lost(14..30)),
			drop(8, 12),
			ControlTypes::Ack(Acknowledgement::Lite(isn + 40)),
		] {
			// 20 ms encodes 200 ticks, enough for one 188-byte repair.
			encode(&mut sender, 0, 2 * tick, &serialize(&control(control_type)));
		}
		seeds.push(Seed {
			target: "srt_connection",
			data: sender,
		});
	}

	// The receiver: data across the wrap with a gap, then a drop request for the gap.
	let mut receiver = vec![ADAPT];
	receiver.extend_from_slice(&isn.as_raw().to_be_bytes());
	receiver.push(0);
	for offset in (0..8).chain(12..20) {
		let data = Packet::Data(DataPacket {
			seq_number: isn + offset,
			message_loc: PacketLocation::ONLY,
			in_order_delivery: false,
			encryption: DataEncryption::None,
			retransmitted: false,
			message_number: MsgNumber(offset),
			timestamp: TimeStamp::from_micros(offset * 1000),
			dest_sockid: SocketId(2),
			payload: PAYLOAD,
		});
		encode(&mut receiver, 0, tick, &serialize(&data));
	}
	encode(&mut receiver, 0, tick, &serialize(&control(drop(8, 11))));
	seeds.push(Seed {
		target: "srt_connection",
		data: receiver,
	});
	seeds
}

/// A `srt_connection` input recorded from this crate's own peer over 150 ticks: it sends media
/// with [`RECEIVE`] and otherwise acknowledges the connection's, so encrypted, one side rotates
/// keys and the other takes its rotations.
fn connection_session(flags: u8, burst: u8) -> Vec<u8> {
	let isn = SeqNumber::new_truncate(u32::MAX - 99);
	let mut data = vec![flags];
	data.extend_from_slice(&isn.as_raw().to_be_bytes());
	data.push(burst);
	let (mut run, _) = ConnectionRun::open(&data).expect("a whole header");
	let encrypted = run.encrypted.map(|direction| match direction {
		MediaDirection::Send => MediaDirection::Receive,
		MediaDirection::Receive => MediaDirection::Send,
	});
	let opened = open_connection(encrypted, isn);
	let opened = Opened {
		settings: ConnectionSettings {
			remote: server(),
			remote_sockid: SocketId(2),
			local_sockid: SocketId(1),
			..opened.settings
		},
		..opened
	};
	let mut peer = Connection::opened(start(), None, opened);
	let mut to_peer = Vec::new();
	for _ in 0..150 {
		let now = run.now.saturating_add(TICK);
		if encrypted == Some(MediaDirection::Send) {
			peer.send(now, now, PEER_PAYLOAD).expect("an open connection sends");
		}
		for packet in mem::take(&mut to_peer) {
			peer.handle(now, Received::new(server(), None, &serialize(&packet)[..]));
		}
		let (sent, _) = drive(&mut peer, now, encrypted, u64::MAX, MAX_DATAGRAMS);
		to_peer = exchange(&mut data, &sent, |record| run.step(record));
	}
	data
}

/// A `srt_caller` input recorded from this crate's listener, keyed for `encrypted` media, over
/// 100 ticks: the handshake, then the connection it opens, which sends media if keyed to.
fn caller_session(flags: u8, encrypted: Option<MediaDirection>) -> Vec<u8> {
	let mut data = vec![flags];
	let (mut caller, induction) = CallerRun::new(flags);
	let mut server = Server::new(encrypted);
	let mut to_server = vec![induction];
	for _ in 0..100 {
		let now = caller.run.now.saturating_add(TICK);
		let mut sent = Vec::new();
		for packet in mem::take(&mut to_server) {
			sent.extend(server.handle(now, peer(), &serialize(&packet), 0));
		}
		if encrypted == Some(MediaDirection::Send) {
			for connection in server.connections.values_mut() {
				connection
					.send(now, now, PEER_PAYLOAD)
					.expect("an open connection sends");
			}
		}
		sent.extend(server.drive(now));
		to_server = exchange(&mut data, &sent, |record| caller.step(record));
	}
	data
}

/// A `srt_listener` input in which a captured caller's handshake arrives from each address in turn, the
/// first left waiting and the rest accepted.
fn crowd(flags: u8) -> Vec<u8> {
	let (_, capture) = CAPTURES[usize::from(flags & ENCRYPTED)];
	let mut data = vec![flags];
	for (port, answer) in [(0, 0), (1, 0), (2, 0), (3, 3)] {
		for record in records(capture).filter(|record| record.port == 0).take(2) {
			encode(&mut data, port + PEERS as u8 * answer, TICK, record.bytes);
		}
	}
	data
}

/// `flags`, then one side of a capture, the datagrams from `port`, as records from port 0.
fn capture_side(flags: u8, capture: &[u8], port: u8) -> Vec<u8> {
	let mut data = vec![flags];
	for record in records(capture).filter(|record| record.port == port) {
		encode(&mut data, 0, record.gap, record.bytes);
	}
	data
}

/// Append what a generated session's peer `sent` in one tick to `data` as records from port 0,
/// the first a [`TICK`] after the last, or an empty one that only moves time on, and return
/// what `step` sends back, taking each as its target would.
fn exchange(data: &mut Vec<u8>, sent: &[Packet], mut step: impl FnMut(&Record) -> Vec<Packet>) -> Vec<Packet> {
	let datagrams = match sent {
		[] => vec![Vec::new()],
		sent => sent.iter().map(serialize).collect(),
	};
	let mut replies = Vec::new();
	let mut gap = TICK;
	for bytes in &datagrams {
		encode(data, 0, gap, bytes);
		replies.extend(step(&Record { port: 0, gap, bytes }));
		gap = Duration::ZERO;
	}
	replies
}

/// Append one record in `records`' framing.
fn encode(data: &mut Vec<u8>, port: u8, gap: Duration, bytes: &[u8]) {
	data.push(port);
	data.extend_from_slice(&u16::try_from(gap.as_micros() / 100).unwrap_or(u16::MAX).to_be_bytes());
	data.extend_from_slice(&u16::try_from(bytes.len()).unwrap().to_be_bytes());
	data.extend_from_slice(bytes);
}

fn serialize(packet: &Packet) -> Vec<u8> {
	let mut bytes = Vec::new();
	packet.serialize(&mut bytes);
	bytes
}

#[cfg(test)]
mod test;
