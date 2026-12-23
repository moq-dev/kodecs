//! Model-checks [`ConnectionStatus`] across every interleaving of the events that close a
//! connection, driven as `Connection::check_timers` and `Connection::next_timer` drive it. The
//! application may close, abort, and disconnect at any time, as often as it likes.

use klaw::{Disabled, Explore, Fair, Machine, Property};

use super::*;

const FLUSH: Duration = Duration::from_secs(2);
const RECEIVE: Duration = Duration::from_secs(3);
/// The last instant an event may happen at; deadlines run past it.
const HORIZON: Instant = Instant::from_elapsed(Duration::from_secs(4));
const SOCKET: SocketId = SocketId(1);

/// A connection's status and what it waits for, with the deadlines it armed.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Shutdown {
	/// Whether the application may stop reading and the peer stop acknowledging forever, so
	/// only deadlines end the drains.
	stalls: bool,
	status: ConnectionStatus,
	now: Instant,
	/// Whether the data stream closed: the application sends no more.
	data_closed: bool,
	/// Whether the socket closed: no more packets arrive.
	socket_closed: bool,
	/// Whether the driver said its socket is gone: nothing may be sent again.
	disconnected: bool,
	peer_idle: bool,
	send_flushed: bool,
	/// Latest media playout including the margin, absent until the first send.
	playout: Option<Instant>,
	receive_drained: bool,
	output_empty: bool,
	/// Whether our SHUTDOWN waits in the output queue.
	shutdown_queued: bool,
	/// Whether the peer has our SHUTDOWN, on which it stops sending.
	shutdown_sent: bool,
	/// The deadline the sender's drain first armed.
	sender_deadline: Option<Instant>,
	/// The deadline the receiver's drain first armed.
	receiver_deadline: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Event {
	/// The application ends its data stream.
	CloseData,
	/// The application sends media with a given playout delay.
	Send(Duration),
	/// The peer's SHUTDOWN arrives.
	ShutdownPacket,
	/// The socket fails.
	CloseSocket,
	/// The peer idle timer expires.
	PeerIdle,
	/// The application or a fatal error closes the connection immediately.
	Abort,
	/// The driver's socket is gone.
	Disconnect,
	/// The peer's media arrives.
	Receive,
	/// The sender gets everything it holds acknowledged, its packets queued for the driver.
	Flush(Duration),
	/// The receiver releases or drops everything it holds.
	Drain,
	/// The driver sends every queued packet.
	Transmit,
	/// A second passes before the next event.
	Advance,
	/// The driver wakes at the connection's next timer.
	Wake,
}

impl Shutdown {
	fn new(stalls: bool) -> Self {
		Self {
			stalls,
			status: ConnectionStatus::with_timeouts(FLUSH, RECEIVE),
			now: Instant::ZERO,
			data_closed: false,
			socket_closed: false,
			disconnected: false,
			peer_idle: false,
			send_flushed: true,
			playout: None,
			receive_drained: true,
			output_empty: true,
			shutdown_queued: false,
			shutdown_sent: false,
			sender_deadline: None,
			receiver_deadline: None,
		}
	}

	/// Whether the network still feeds the connection, as `Connection::handle_packet_input`
	/// and `handle_data_input` take it.
	fn takes_input(&self) -> bool {
		self.status.is_open() && self.status.local_drain_deadline().is_none()
	}

	/// The status's part of `Connection::next_timer`.
	fn wake(&self) -> Option<Instant> {
		if self.status.is_closed() {
			return None;
		}
		if let Some(deadline) = self.status.local_drain_deadline() {
			return Some(if self.receive_drained { self.now } else { deadline });
		}
		self.status.next_check(
			self.now,
			self.playout,
			self.send_flushed,
			self.receive_drained,
			self.output_empty,
		)
	}

	/// The status's part of `Connection::check_timers`.
	fn poll(&mut self) {
		if self.status.is_closed() {
			return;
		}
		if self.status.local_drain_deadline().is_some() {
			self.status
				.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
			return;
		}
		self.status
			.check_receive_close_timeout(self.now, self.receive_drained, SOCKET);
		if self.status.check_sender_shutdown(
			self.now,
			self.playout,
			self.send_flushed,
			self.receive_drained,
			self.output_empty,
		) {
			self.output_empty = false;
			self.shutdown_queued = true;
		}
	}

	fn record(&mut self) {
		self.sender_deadline = self.sender_deadline.or(self.status.sender_deadline());
		if let ReceiverStatus::Drain(deadline) = self.status.receiver {
			self.receiver_deadline.get_or_insert(deadline);
		}
	}

	/// Whether either direction started closing.
	fn closing(&self) -> bool {
		!matches!(self.status.sender, SenderStatus::Open(_)) || !matches!(self.status.receiver, ReceiverStatus::Open(_))
	}
}

impl Machine for Shutdown {
	type Event = Event;
	type Output = ();

	fn step(&mut self, event: Event, _: &mut Vec<()>) -> Result<(), Disabled> {
		use Event::*;
		let now = self.now;
		match event {
			Abort => {
				if self.takes_input() {
					self.output_empty = false;
					self.shutdown_queued = true;
				}
				if self.status.is_open() {
					self.status.close();
				}
			}
			Disconnect => {
				self.output_empty = true;
				if self.takes_input() {
					self.disconnected = true;
					self.status.disconnect(now);
				}
			}
			CloseData => {
				if self.takes_input() {
					self.data_closed = true;
					self.status.on_data_stream_closed(now);
				}
			}
			Send(delay) if self.takes_input() && !self.data_closed && self.send_flushed => {
				self.send_flushed = false;
				self.playout = self.playout.max(Some(now.saturating_add(delay)));
			}
			ShutdownPacket if self.takes_input() && !self.socket_closed => {
				self.status.handle_shutdown_packet(now, SOCKET)
			}
			CloseSocket if self.takes_input() && !self.socket_closed => {
				self.socket_closed = true;
				self.status.on_socket_closed(now);
			}
			PeerIdle if self.takes_input() && !self.peer_idle => {
				self.peer_idle = true;
				// `Output::shutdown` replaces the queue with a SHUTDOWN.
				self.output_empty = false;
				self.shutdown_queued = true;
				self.status.peer_idle(now);
			}
			// Each packet may queue an ACK or NAK.
			Receive
				if self.takes_input()
					&& !self.socket_closed
					&& !self.shutdown_sent
					&& (self.receive_drained || self.output_empty) =>
			{
				self.receive_drained = false;
				self.output_empty = false;
			}
			Flush(margin) if self.takes_input() && !self.send_flushed => {
				// A full ACK can change the RTT margin during drain.
				if self.data_closed {
					self.playout = self.playout.map(|at| at.saturating_add(margin));
				}
				self.send_flushed = true;
				self.output_empty = false;
			}
			Drain if self.status.is_open() && !self.receive_drained => self.receive_drained = true,
			Transmit if !self.output_empty => {
				self.output_empty = true;
				self.shutdown_sent |= self.shutdown_queued;
			}
			Advance if self.status.is_open() && now < HORIZON => self.now = now.saturating_add(Duration::from_secs(1)),
			// A deadline still due after a poll, such as the sender's drain passing as its
			// shutdown does, wakes the driver at once.
			Wake => match self.wake() {
				Some(wake) if wake >= now => self.now = wake,
				_ => return Err(Disabled),
			},
			_ => return Err(Disabled),
		}
		// An event can arm a deadline that the poll after it passes.
		self.record();
		self.poll();
		self.record();
		Ok(())
	}

	fn invariant(&self) -> Result<(), &'static str> {
		if self.status.close_cause().is_some() != (self.closing() || self.status.is_closed()) {
			return Err("CauseExactlyWhileClosingOrClosed");
		}
		if self.peer_idle && self.status.sender != SenderStatus::Closed {
			return Err("PeerIdleClosesSender");
		}
		// An abort's SHUTDOWN cuts playout short on purpose.
		if self.shutdown_queued
			&& self.status.is_open()
			&& self.receiver_deadline.is_none()
			&& self.sender_deadline.is_some_and(|timeout| self.now < timeout)
			&& self.playout.is_some_and(|playout| self.now < playout)
		{
			return Err("ShutdownBeforePlayout");
		}
		if self.disconnected && !self.output_empty {
			return Err("SilentOnceDisconnected");
		}
		// A driver that wakes at once to find nothing to do spins.
		if self.wake().is_some_and(|wake| wake <= self.now) {
			let mut polled = self.clone();
			polled.poll();
			if polled.status == self.status {
				return Err("NoSpin");
			}
		}
		Ok(())
	}
}

impl Explore for Shutdown {
	fn events(&self, out: &mut Vec<Event>) {
		use Event::*;
		out.extend([
			CloseData,
			Send(Duration::from_secs(1)),
			Send(Duration::from_secs(3)),
			ShutdownPacket,
			CloseSocket,
			PeerIdle,
			Abort,
			Disconnect,
			Receive,
			Flush(Duration::ZERO),
			Flush(Duration::from_secs(1)),
			Drain,
			Transmit,
			Advance,
			Wake,
		]);
	}

	fn transition(&self, event: &Event, next: &Self, _: &[()]) -> Result<(), &'static str> {
		use Event::*;
		let cause = match event {
			CloseData => Some(Close::Local),
			ShutdownPacket => Some(Close::Shutdown),
			CloseSocket | Disconnect => Some(Close::Socket),
			PeerIdle => Some(Close::PeerIdle),
			Abort => Some(Close::Aborted),
			_ => None,
		};
		if next.status.close_cause() != self.status.close_cause().or(cause) {
			return Err("FirstCloseCauseWins");
		}
		if self.status.is_closed() && next.status != self.status {
			return Err("ClosedStaysClosed");
		}
		// An abort bypasses both drains.
		if matches!(event, Abort) {
			return next.status.is_closed().then_some(()).ok_or("AbortCloses");
		}
		// Unless the peer is gone, the sender stops only once it flushed or its deadline passed.
		if self.status.sender != SenderStatus::Closed
			&& next.status.sender == SenderStatus::Closed
			&& !matches!(event, PeerIdle | Disconnect)
			&& !(next.send_flushed && next.output_empty)
			&& next.sender_deadline.is_none_or(|deadline| next.now < deadline)
		{
			return Err("SenderDrainKeepsMedia");
		}
		if self.status.is_closed() || next.status.is_open() {
			return Ok(());
		}
		// The receiver drained: what it held is released, or its deadline passed.
		match next.receiver_deadline {
			Some(deadline) if next.receive_drained || next.now >= deadline => {}
			Some(_) => return Err("ReceiverDrainKeepsMedia"),
			None => return Err("ClosedWithoutDraining"),
		}
		Ok(())
	}
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Class {
	Flush,
	Drain,
	Transmit,
	Wake,
}

impl Fair for Shutdown {
	type Class = Class;

	fn fairness(&self, event: &Event) -> Option<Class> {
		match event {
			Event::Flush(_) | Event::Drain if self.stalls => None,
			Event::Flush(_) => Some(Class::Flush),
			Event::Drain => Some(Class::Drain),
			Event::Transmit => Some(Class::Transmit),
			Event::Wake => Some(Class::Wake),
			_ => None,
		}
	}

	fn strong(_: &Class) -> bool {
		false
	}
}

const MAX_STATES: usize = 200_000;

/// Closing either direction closes the link, whatever the application reads and the peer
/// acknowledges or sends.
#[test]
fn shutdown_closes() {
	let closes = [Property::leads_to(
		"ClosingCloses",
		Shutdown::closing,
		|model: &Shutdown| model.status.is_closed(),
	)];
	for stalls in [false, true] {
		let stats = klaw::checker(Shutdown::new(stalls))
			.max_states(MAX_STATES)
			.live(&closes)
			.unwrap();
		assert!(stats.distinct > 1_000, "{stats:?}");
	}
}

/// The model reaches each way a connection closes.
#[test]
fn shutdown_reaches_each_close() {
	let witness = |goal: fn(&Shutdown) -> bool| {
		klaw::checker(Shutdown::new(false))
			.max_states(MAX_STATES)
			.find(|model, _| goal(model))
			.unwrap()
			.is_some()
	};
	// A flushed sender can wait for playout either side of its hard deadline.
	for capped in [false, true] {
		assert!(
			klaw::checker(Shutdown::new(false))
				.max_states(MAX_STATES)
				.find(|m, _| m.send_flushed
					&& m.output_empty
					&& m.receiver_deadline.is_none()
					&& matches!(m.status.sender, SenderStatus::Shutdown(timeout)
					if m.playout.is_some_and(|at| m.now < at && (at > timeout) == capped)))
				.unwrap()
				.is_some()
		);
	}
	// The sender drains its media, then closes the link.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Close::Local)
		&& m.receiver_deadline.is_some()
		&& m.sender_deadline.is_some_and(|deadline| m.now < deadline)
		&& m.send_flushed));
	// The sender's drain deadline passes with media still unacknowledged.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.sender == SenderStatus::Closed
		&& m.receiver_deadline.is_some()
		&& !m.peer_idle
		&& !m.disconnected
		&& !m.send_flushed));
	// The receiver's drain deadline passes after ours, with a peer that sends on.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Close::Local)
		&& m.shutdown_sent
		&& !m.peer_idle
		&& !m.disconnected
		&& m.receiver_deadline.is_some_and(|deadline| m.now >= deadline)
		&& !m.receive_drained));
	// The receiver releases what it holds after the peer's SHUTDOWN.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Close::Shutdown)
		&& m.status.sender != SenderStatus::Closed
		&& !m.socket_closed
		&& !m.peer_idle
		&& m.receiver_deadline.is_some()));
	// The receiver's drain deadline passes with media still held, after the peer went idle.
	assert!(witness(|m| m.status.is_closed()
		&& m.status.close_cause() == Some(Close::PeerIdle)
		&& m.receiver_deadline.is_some_and(|deadline| m.now >= deadline)
		&& !m.receive_drained));
	assert!(witness(|m| m.status.close_cause() == Some(Close::Socket)));
	assert!(witness(|m| m.status.close_cause() == Some(Close::Aborted)));
	// A lost socket still leaves time to release what arrived, whatever else began closing.
	assert!(witness(|m| m.disconnected && m.status.is_open() && !m.receive_drained));
	assert!(witness(|m| m.disconnected
		&& m.status.is_closed()
		&& m.status.close_cause() == Some(Close::Local)));
	// An abort's SHUTDOWN outlasts the connection, until it is sent or the socket is lost.
	assert!(witness(|m| m.status.is_closed()
		&& m.shutdown_queued
		&& !m.output_empty));
	assert!(witness(|m| m.peer_idle && m.status.close_cause() == Some(Close::Local)));
}
