mod config;
mod dial;

pub use config::{Config, ConfigError};
pub use dial::Dial;

use std::{
	net::{IpAddr, SocketAddr},
	time::Duration,
};

use bytes::{Buf, Bytes};
use rand::CryptoRng;

use crate::{
	Instant,
	access::RejectReason,
	connection::{Close, Connection as Opened, ConnectionSettings, DuplexConnection, Offer},
	packet::{Packet, PacketParseError, ReceivePacketError},
	protocol::pending_connection::HandshakeError,
	statistics::SocketStatistics,
};

use dial::{Dialing, Step};

/// The most bytes one UDP send carries over IPv4, however many datagrams share it.
const MAX_TRANSMIT: usize = 65_507;

/// One SRT connection, from its handshake to its close: a call [`dial`](Self::dial) makes, or one a
/// [`Listener`](crate::Listener) accepts.
///
/// It touches no socket or clock. After every call that takes input, send what
/// [`poll_transmit`](Self::poll_transmit) returns and take what [`poll_recv`](Self::poll_recv)
/// and [`poll_event`](Self::poll_event) hold, each until `None`. Then wait for a datagram, for
/// media to send, or for [`poll_timeout`](Self::poll_timeout), which goes to
/// [`handle_timeout`](Self::handle_timeout). It is over after [`Event::Closed`].
///
/// ```no_run
/// # fn play() -> Result<(), Box<dyn std::error::Error>> {
/// use std::{net::UdpSocket, time::Duration};
///
/// use kodecs_srt::{Config, Connection, Dial, Event, Instant, Received};
///
/// let socket = UdpSocket::bind("0.0.0.0:0")?;
/// let start = std::time::Instant::now();
/// let now = || Instant::from_elapsed(start.elapsed());
/// let dial = Dial {
///     remote: "192.0.2.1:9000".parse()?,
///     local: None,
///     stream_id: Some("#!::r=live,m=request".parse()?),
///     encryption: None,
/// };
/// let mut conn = Connection::dial(now(), dial, &Config::default(), &mut rand::rng());
/// let (mut outgoing, mut incoming) = (Vec::new(), [0; 1500]);
/// loop {
///     while let Some(transmit) = conn.poll_transmit(now(), u64::MAX, 1, &mut outgoing) {
///         // A failed send is a lost datagram, which the connection recovers from.
///         let _ = socket.send_to(&outgoing, transmit.remote);
///     }
///     while let Some((_sent, payload)) = conn.poll_recv(now()) {
///         println!("{} bytes", payload.len());
///     }
///     while let Some(event) = conn.poll_event() {
///         match event {
///             Event::Closed(reason) => return Err(reason.into()),
///             event => println!("{event:?}"),
///         }
///     }
///     let wait = conn.poll_timeout().map_or(Duration::MAX, |at| at - now());
///     socket.set_read_timeout(Some(wait.max(Duration::from_micros(1))))?;
///     if let Ok((length, remote)) = socket.recv_from(&mut incoming) {
///         conn.handle(now(), Received::new(remote, None, &incoming[..length]));
///     }
///     conn.handle_timeout(now());
/// }
/// # }
/// ```
///
/// Dropping it tells the peer nothing, so [`close`](Self::close) or [`abort`](Self::abort) first.
/// Each call takes the time since the fixed origin of an [`Instant`]. A clock that steps back
/// stands still instead.
#[derive(Debug)]
pub struct Connection {
	remote: SocketAddr,
	/// The local address the peer last reached.
	local: Option<IpAddr>,
	state: State,
	/// The latest time any call gave.
	now: Instant,
	/// The latest time the driver could have taken a payload. One due by then has had its wake.
	offered: Instant,
	/// What the handshake settled, until [`Event::Connected`] reports it.
	connected: Option<Negotiated>,
	/// Whether [`Event::Closed`] was returned.
	closed: bool,
	/// Whether [`Self::abort`] ended it, rather than the peer breaking the protocol.
	aborted: bool,
}

#[derive(Debug)]
enum State {
	Dialing(Box<Dialing>),
	Open(Box<DuplexConnection>),
	/// The call ended without a connection.
	Ended(Reason),
}

/// One datagram a socket received.
///
/// Parses it once. A malformed one is counted in [`SocketStatistics::rx_parse_errors`] when the
/// connection takes it.
#[derive(Debug)]
pub struct Received {
	pub(crate) remote: SocketAddr,
	pub(crate) local: Option<IpAddr>,
	pub(crate) packet: Result<Packet, PacketParseError>,
}

impl Received {
	/// The `datagram` that `remote` sent to `local`, or to `None` where the socket doesn't say.
	/// Media in a [`Bytes`] is not copied.
	pub fn new(remote: SocketAddr, local: Option<IpAddr>, mut datagram: impl Buf) -> Self {
		// A handshake lays out its address by the family its sender reached us over, which a
		// dual-stack socket reports as an IPv4-mapped IPv6 address.
		let ipv6 = remote.ip().to_canonical().is_ipv6();
		Self {
			remote,
			local,
			packet: Packet::parse(&mut datagram, ipv6),
		}
	}
}

/// Where to send the datagrams [`Connection::poll_transmit`] wrote.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
#[non_exhaustive]
pub struct Transmit {
	/// The peer's address.
	pub remote: SocketAddr,
	/// The local address to send from, or `None` to let the socket choose.
	pub local: Option<IpAddr>,
	/// The size of each datagram when there are several, of which the last may be shorter. `None`
	/// for a single one.
	pub segment_size: Option<usize>,
	/// How many of the bytes are payload sent again, which the call's `budget` paid for.
	pub retransmitted: u64,
}

/// A change [`Connection::poll_event`] reports.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Event {
	/// The handshake finished. Media can flow.
	Connected(Negotiated),
	/// The connection is over: everything it had to send or release is out.
	Closed(Reason),
}

/// Why a connection ended: the first cause, whatever followed it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Reason {
	/// The listener refused the call.
	#[error("the listener refused the call: {0}")]
	Refused(RejectReason),
	/// The listener did not answer the call within 3 seconds.
	#[error("the listener did not answer")]
	Timeout,
	/// The listener's answer left no usable connection.
	#[error(transparent)]
	Handshake(#[from] HandshakeError),
	/// The peer closed it.
	#[error("the peer closed the connection")]
	Shutdown,
	/// The peer went silent for the idle timeout.
	#[error("the peer went silent")]
	PeerIdle,
	/// [`Connection::close`] was called.
	#[error("closed locally")]
	Local,
	/// [`Connection::abort`] was called.
	#[error("aborted locally")]
	Aborted,
	/// [`Connection::disconnect`] was called.
	#[error("the socket failed")]
	Socket,
	/// The peer sent media the wrong way on an encrypted connection, or took none of the new keys
	/// it was offered until the old ones ran out.
	#[error("the peer broke the protocol")]
	Protocol,
}

/// Why [`Connection::send`] took nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum SendError {
	/// The handshake is still under way. Wait for [`Event::Connected`].
	#[error("the connection is not open yet")]
	Connecting,
	/// The connection is closing or closed.
	#[error("the connection closed")]
	Closed,
	/// The connection's encryption keys it to receive only.
	#[error("the connection only receives")]
	ReceiveOnly,
}

/// What the handshake settled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Negotiated {
	latency: Duration,
	peer_latency: Duration,
	max_payload: usize,
}

impl Negotiated {
	fn new(settings: &ConnectionSettings) -> Self {
		Self {
			latency: settings.recv_tsbpd_latency,
			peer_latency: settings.send_tsbpd_latency,
			max_payload: settings.max_payload_size.into(),
		}
	}

	/// How long after the peer sends media [`Connection::poll_recv`] returns it.
	pub fn latency(&self) -> Duration {
		self.latency
	}

	/// How long after we send media the peer plays it.
	pub fn peer_latency(&self) -> Duration {
		self.peer_latency
	}

	/// The most bytes of media one packet to the peer carries.
	pub fn max_payload(&self) -> usize {
		self.max_payload
	}
}

impl Connection {
	/// Call a listener, repeating the handshake until it answers or 3 seconds pass. `rng` seeds
	/// the connection's identifiers and keys.
	///
	/// A passphrase costs about a millisecond here, to derive the key that protects the others.
	pub fn dial(now: Instant, dial: Dial, config: &Config, rng: &mut (impl CryptoRng + ?Sized)) -> Self {
		Self {
			remote: dial.remote,
			local: dial.local.filter(|local| !local.is_unspecified()),
			state: State::Dialing(Box::new(Dialing::start(now, dial, config, rng))),
			now,
			offered: now,
			connected: None,
			closed: false,
			aborted: false,
		}
	}

	/// The listener's end of the call `opened` answers, which first sends the response from `local`.
	pub(crate) fn accepted(now: Instant, local: Option<IpAddr>, mut opened: Opened) -> Self {
		opened.handshake.defer_response();
		Self {
			remote: opened.settings.remote,
			local,
			connected: Some(Negotiated::new(&opened.settings)),
			state: State::Open(Box::new(DuplexConnection::new(opened))),
			now,
			offered: now,
			closed: false,
			aborted: false,
		}
	}

	/// Take a datagram from the socket. One from anyone but the peer changes nothing.
	pub fn handle(&mut self, now: Instant, received: Received) {
		let now = self.advance(now);
		let Received { remote, local, packet } = received;
		let local_sockid = match &self.state {
			State::Dialing(dialing) => dialing.local_sockid(),
			State::Open(connection) => connection.settings().local_sockid,
			State::Ended(_) => return,
		};
		if remote == self.remote && packet.as_ref().is_ok_and(|p| p.dest_sockid() == local_sockid) {
			self.local = local.or(self.local);
		}
		if let State::Open(connection) = &mut self.state {
			let packet = packet.map(|packet| (packet, remote)).map_err(ReceivePacketError::Parse);
			connection.handle_packet_input(now, packet);
			return;
		}
		match packet {
			Ok(packet) => self.advance_dial(|dialing| dialing.handle(now, packet, remote)),
			Err(error) => tracing::debug!(%remote, %error, "ignored a malformed handshake packet"),
		}
	}

	/// Do what is due at `now`: call it when [`poll_timeout`](Self::poll_timeout) says, and as
	/// often besides as is convenient.
	pub fn handle_timeout(&mut self, now: Instant) {
		let now = self.advance(now);
		self.offered = now;
		match &mut self.state {
			State::Open(connection) => connection.run_timers(now),
			State::Dialing(_) => self.advance_dial(|dialing| dialing.handle_timeout(now)),
			State::Ended(_) => {}
		}
	}

	/// Replace `buf` with datagrams to send, or return `None` if there are none yet.
	///
	/// Up to `max_datagrams` that a UDP send with segmentation offload can carry share `buf`, or
	/// one if that is zero. `budget` caps the payload bytes sent again, `u64::MAX` for no cap. A
	/// repair past it is skipped as if the network lost it, and offered again for as long as the
	/// peer can still use it.
	#[must_use]
	pub fn poll_transmit(
		&mut self,
		now: Instant,
		budget: u64,
		max_datagrams: usize,
		buf: &mut Vec<u8>,
	) -> Option<Transmit> {
		let now = self.advance(now);
		buf.clear();
		let mut transmit = Transmit {
			remote: self.remote,
			local: self.local,
			segment_size: None,
			retransmitted: 0,
		};
		let connection = match &mut self.state {
			State::Dialing(dialing) => {
				dialing.output.take()?.serialize(buf);
				return Some(transmit);
			}
			State::Open(connection) => connection,
			State::Ended(_) => return None,
		};
		// The first datagram sets the size of the rest, and a shorter one ends them.
		let mut segment = 0;
		let mut count = 0;
		while count < max_datagrams.max(1) {
			let mut length = 0;
			let packet = connection.offer_packets(now, |packet| {
				if payload_sent_again(packet) > budget - transmit.retransmitted {
					return Offer::Refuse;
				}
				let start = buf.len();
				packet.serialize(buf);
				length = buf.len() - start;
				if count > 0 && (length > segment || buf.len() > MAX_TRANSMIT) {
					buf.truncate(start);
					return Offer::Leave;
				}
				Offer::Take
			});
			let Some(packet) = packet else { break };
			transmit.retransmitted += payload_sent_again(&packet);
			count += 1;
			if count == 1 {
				segment = length;
			}
			if length < segment {
				break;
			}
		}
		if count > 1 {
			transmit.segment_size = Some(segment);
		}
		(count > 0).then_some(transmit)
	}

	/// The next change, or `None`. [`Event::Closed`] comes last, once the final datagram has left.
	#[must_use]
	pub fn poll_event(&mut self) -> Option<Event> {
		if let Some(negotiated) = self.connected.take() {
			return Some(Event::Connected(negotiated));
		}
		if self.closed {
			return None;
		}
		let reason = match &self.state {
			State::Open(connection) if !connection.is_open() && !connection.has_output() => {
				match connection.close_cause()? {
					Close::Shutdown => Reason::Shutdown,
					Close::PeerIdle => Reason::PeerIdle,
					Close::Local => Reason::Local,
					Close::Socket => Reason::Socket,
					Close::Aborted if self.aborted => Reason::Aborted,
					Close::Aborted => Reason::Protocol,
				}
			}
			State::Dialing(_) | State::Open(_) => return None,
			State::Ended(reason) => *reason,
		};
		self.closed = true;
		Some(Event::Closed(reason))
	}

	/// The next payload due by `now` and when the peer sent it on this side's clock, or `None`.
	///
	/// Payloads come in order. One the peer could not repair in time is skipped. Leaving payloads
	/// here holds the peer back once the buffer fills.
	#[must_use]
	pub fn poll_recv(&mut self, now: Instant) -> Option<(Instant, Bytes)> {
		let now = self.advance(now);
		self.offered = now;
		match &mut self.state {
			State::Open(connection) => connection.next_data(now),
			State::Dialing(_) | State::Ended(_) => None,
		}
	}

	/// When to call [`handle_timeout`](Self::handle_timeout) if nothing happens sooner, or `None`
	/// once [`Event::Closed`] was returned.
	///
	/// It is due at once while an event or a last datagram waits to be taken.
	/// A payload that comes due wakes the driver once. One left unread after that wakes nothing,
	/// so a driver without room for it sleeps until something else is due.
	#[must_use]
	pub fn poll_timeout(&self) -> Option<Instant> {
		let at = match &self.state {
			// An event waits, or a last datagram does before it.
			_ if self.connected.is_some() => self.now,
			State::Dialing(dialing) => dialing.next_timer(),
			State::Open(connection) if connection.is_open() => {
				let releasing = connection.next_release().is_some_and(|release| release > self.offered);
				connection.next_timer(self.now, releasing)
			}
			State::Open(_) | State::Ended(_) if self.closed => return None,
			State::Open(_) | State::Ended(_) => self.now,
		};
		Some(at.max(self.now))
	}

	/// Queue `payload` for the peer to play a latency after `at`, its source time.
	///
	/// A payload longer than [`Negotiated::max_payload`] takes several packets. A full buffer
	/// evicts its oldest packets, counted in [`SocketStatistics::tx_dropped_data`].
	pub fn send(&mut self, now: Instant, at: Instant, payload: Bytes) -> Result<(), SendError> {
		let now = self.advance(now);
		let connection = match &mut self.state {
			State::Dialing(_) => return Err(SendError::Connecting),
			State::Ended(_) => return Err(SendError::Closed),
			State::Open(connection) => connection,
		};
		if connection.close_cause().is_some() {
			return Err(SendError::Closed);
		}
		if connection.is_receive_only() {
			return Err(SendError::ReceiveOnly);
		}
		connection.handle_data_input(now, Some((at, payload)));
		Ok(())
	}

	/// Finish: deliver what was sent, for up to twice the peer's latency, then tell the peer. What
	/// the peer sent before then still arrives, unless it stays unread for twice our latency more.
	/// Does nothing once closing.
	pub fn close(&mut self, now: Instant) {
		let now = self.advance(now);
		match &mut self.state {
			State::Open(connection) => connection.handle_data_input(now, None),
			State::Dialing(_) => self.state = State::Ended(Reason::Local),
			State::Ended(_) => {}
		}
	}

	/// Stop now: tell the peer at once, and drop whatever either side has not delivered. Does
	/// nothing once over.
	///
	/// A caller a [`Listener`](crate::Listener) accepted that has yet to be sent its response is
	/// refused with [`CoreRejectReason::Close`](crate::access::CoreRejectReason::Close) instead, so
	/// it never connects. That is sent once, so a caller that misses it waits out its own timeout.
	pub fn abort(&mut self, now: Instant) {
		let now = self.advance(now);
		match &mut self.state {
			State::Open(connection) => {
				self.aborted |= connection.close_cause().is_none();
				connection.abort(now);
			}
			State::Dialing(_) => self.state = State::Ended(Reason::Aborted),
			State::Ended(_) => {}
		}
	}

	/// The socket is dead: send nothing more, but still release what already arrived. Does nothing
	/// once over.
	pub fn disconnect(&mut self, now: Instant) {
		let now = self.advance(now);
		match &mut self.state {
			State::Open(connection) => connection.disconnect(now),
			State::Dialing(_) => self.state = State::Ended(Reason::Socket),
			State::Ended(_) => {}
		}
	}

	/// The counters so far, all zero until the handshake finishes.
	pub fn stats(&self, now: Instant) -> SocketStatistics {
		match &self.state {
			State::Open(connection) => connection.snapshot(self.now.max(now)),
			State::Dialing(_) | State::Ended(_) => SocketStatistics::default(),
		}
	}

	/// Panics if the send or receive buffer escapes its own capacity or ordering.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		if let State::Open(connection) = &self.state {
			connection.assert_bounded();
		}
	}

	fn advance(&mut self, now: Instant) -> Instant {
		self.now = self.now.max(now);
		self.now
	}

	/// Move the call on by `step`, if the handshake is still under way.
	fn advance_dial(&mut self, step: impl FnOnce(Dialing) -> Step) {
		self.state = match std::mem::replace(&mut self.state, State::Ended(Reason::Timeout)) {
			State::Dialing(dialing) => match step(*dialing) {
				Step::Dialing(dialing) => State::Dialing(Box::new(dialing)),
				Step::Opened(opened) => {
					self.connected = Some(Negotiated::new(&opened.settings));
					State::Open(Box::new(DuplexConnection::new(opened)))
				}
				Step::Ended(reason) => State::Ended(reason),
			},
			state => state,
		};
	}
}

/// The payload bytes `packet` sends again, zero for anything but a retransmission.
fn payload_sent_again(packet: &Packet) -> u64 {
	match packet {
		Packet::Data(data) if data.retransmitted => data.payload.len() as u64,
		_ => 0,
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod parity;
#[cfg(test)]
mod test;
