//! The far end of a session, driven through the public API by a test that carries every datagram.

use std::net::SocketAddr;

use bytes::Bytes;
use rand::{Rng, SeedableRng, rngs::StdRng};

use crate::{
	Config, Connection, Dial, Event, Instant, Listener, ListenerEvent, Reason, Received,
	access::CoreRejectReason,
	packet::{Packet, TimeStamp},
};

pub(crate) const LISTENER: ([u8; 4], u16) = ([127, 0, 0, 1], 2000);
pub(crate) const CALLER: ([u8; 4], u16) = ([127, 0, 0, 1], 2001);

/// Draw one complete protocol seed from a deterministic source. Filling bytes preserves the
/// source's byte stream, unlike sampling an array of integers.
pub(crate) fn seed(rng: &mut impl Rng) -> [u8; 32] {
	let mut seed = [0; 32];
	rng.fill_bytes(&mut seed);
	seed
}

pub(crate) fn seed_from_u64(value: u64) -> [u8; 32] {
	seed(&mut StdRng::seed_from_u64(value))
}

/// The next datagram `connection` sends at `now`, however many repairs that takes.
pub(crate) fn transmit(connection: &mut Connection, now: Instant) -> Option<Vec<u8>> {
	let mut buf = Vec::new();
	connection.poll_transmit(now, u64::MAX, 1, &mut buf).map(|_| buf)
}

pub(crate) fn parse(datagram: &[u8]) -> Packet {
	Packet::parse(&mut &datagram[..], false).expect("a valid packet")
}

/// The timestamp of the first media `connection` sends for a payload sent at `at`.
pub(crate) fn first_media_timestamp(connection: &mut Connection, at: Instant) -> TimeStamp {
	assert!(matches!(connection.poll_event(), Some(Event::Connected(_))));
	connection.send(at, at, Bytes::from_static(b"media")).unwrap();
	let mut now = at;
	loop {
		while let Some(datagram) = transmit(connection, now) {
			if let Packet::Data(data) = parse(&datagram) {
				return data.timestamp;
			}
		}
		assert_eq!(connection.poll_event(), None, "it ended first");
		now = connection.poll_timeout().expect("it is open");
		connection.handle_timeout(now);
	}
}

/// A listener that accepts the end under test, or a caller that it does.
pub(crate) struct Peer {
	listener: Option<Listener>,
	connection: Option<Connection>,
	/// Where the end under test sends from.
	remote: SocketAddr,
	events: Vec<Event>,
}

impl Peer {
	/// Waits for [`CALLER`] to call [`LISTENER`].
	pub(crate) fn listening(now: Instant, config: &Config, rng: &mut impl Rng) -> Self {
		Self {
			listener: Some(Listener::new(now, config, seed(rng))),
			connection: None,
			remote: CALLER.into(),
			events: Vec::new(),
		}
	}

	/// A caller waiting for its conclusion's response, and the connection `listener` accepted it with.
	pub(crate) fn calling(
		now: Instant,
		config: &Config,
		listener: &mut Listener,
		rng: &mut impl Rng,
	) -> (Self, Connection) {
		let dial = Dial {
			remote: LISTENER.into(),
			local: None,
			stream_id: None,
			encryption: None,
		};
		let mut call = Connection::dial(now, dial, config, seed(rng));
		let induction = transmit(&mut call, now).expect("the call starts at once");
		let receive = |datagram: &[u8]| Received::new(CALLER.into(), None, datagram);
		assert!(listener.handle(now, receive(&induction)).is_none());
		let mut buf = Vec::new();
		assert!(listener.poll_transmit(&mut buf).is_some(), "an induction is answered");
		call.handle(now, Received::new(LISTENER.into(), None, &buf[..]));
		let conclusion = transmit(&mut call, now).expect("the induction concludes");
		let Some(ListenerEvent::Incoming(incoming)) = listener.handle(now, receive(&conclusion)) else {
			panic!("the caller asks");
		};
		let (_, connection) = listener.accept(now, incoming, None).unwrap();
		let peer = Self {
			listener: None,
			connection: Some(call),
			remote: LISTENER.into(),
			events: Vec::new(),
		};
		(peer, connection)
	}

	pub(crate) fn has_connected(&self) -> bool {
		matches!(self.events.first(), Some(Event::Connected(_)))
	}

	/// Its end of the session, once it has connected.
	pub(crate) fn connected(&mut self) -> Option<&mut Connection> {
		let connected = self.has_connected();
		self.connection.as_mut().filter(|_| connected)
	}

	/// Whether it is a caller that has yet to hear whether it is connected.
	pub(crate) fn waits(&self) -> bool {
		self.listener.is_none() && self.events.is_empty()
	}

	/// Whether it is a caller refused by a connection aborted before answering it.
	pub(crate) fn refused(&self) -> bool {
		self.events == [Event::Closed(Reason::Refused(CoreRejectReason::Close.into()))]
	}

	/// Take a datagram from the end under test, and send what that causes to `out`.
	pub(crate) fn handle(&mut self, now: Instant, datagram: &[u8], out: &mut Vec<Vec<u8>>) {
		let mut received = Received::new(self.remote, None, datagram);
		if let Some(listener) = &mut self.listener {
			let event = listener.handle(now, received);
			let mut buf = Vec::new();
			while listener.poll_transmit(&mut buf).is_some() {
				out.push(buf.clone());
			}
			received = match event {
				Some(ListenerEvent::Connection(_, received)) => received,
				Some(ListenerEvent::Incoming(incoming)) => {
					assert!(self.connection.is_none(), "a second caller");
					self.connection = Some(listener.accept(now, incoming, None).unwrap().1);
					return self.flush(now, out);
				}
				None => return,
			};
		}
		self.connection
			.as_mut()
			.expect("only its caller sends it anything")
			.handle(now, received);
		self.flush(now, out);
	}

	/// Run its timers at `now`, release what is due, and send what it has to `out`.
	pub(crate) fn drive(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
		if let Some(connection) = &mut self.connection {
			connection.handle_timeout(now);
			while connection.poll_recv(now).is_some() {}
		}
		self.flush(now, out);
	}

	fn flush(&mut self, now: Instant, out: &mut Vec<Vec<u8>>) {
		if let Some(connection) = &mut self.connection {
			out.extend(std::iter::from_fn(|| transmit(connection, now)));
			self.events.extend(std::iter::from_fn(|| connection.poll_event()));
		}
	}
}
