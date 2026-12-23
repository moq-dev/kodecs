mod status;
pub use status::Close;
pub(crate) use status::ConnectionStatus;

use std::{
	convert::TryFrom,
	fmt::{self, Debug},
	io,
	net::SocketAddr,
	time::Duration,
};

use crate::Instant;

use bytes::Bytes;

use crate::{
	access::CoreRejectReason,
	options::*,
	packet::*,
	protocol::{
		handshake::Handshake,
		output::Output,
		receiver::{Receiver, ReceiverContext},
		sender::{Sender, SenderContext},
		time::{Rtt, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

/// A completed handshake. Pass it to [`DuplexConnection::new`] to start exchanging media.
#[derive(Debug, Eq, PartialEq)]
pub struct Connection {
	/// Parameters agreed during the handshake and local buffering policy.
	pub settings: ConnectionSettings,
	/// The keys, if the connection is encrypted, which only its media direction gets.
	pub(crate) cipher: Option<CipherSettings>,
	pub(crate) handshake: Handshake,
}

/// Negotiated transport parameters and local limits for one peer.
#[derive(Debug, Eq, PartialEq, Clone)]
pub struct ConnectionSettings {
	/// Peer address for outgoing datagrams and incoming source checks.
	pub remote: SocketAddr,

	/// The socket id of the UDT entity on the other side
	pub(crate) remote_sockid: SocketId,

	/// The local UDT socket id
	pub(crate) local_sockid: SocketId,

	/// The time that this socket started at, used to develop timestamps
	/// This is precisely the time that the Initiator sends the first packet (or an approximation if not the initiator, assuming symmetrical latency)
	pub(crate) socket_start_time: Instant,

	/// Initial round-trip time. The caller measures it during the handshake. The listener uses 100 ms.
	pub rtt: Duration,

	/// The first sequence number that will be sent/received
	pub(crate) init_seq_num: SeqNumber,

	/// Maximum outgoing payload in bytes per packet. Larger messages are split.
	pub max_payload_size: PacketSize,

	/// The largest payload the peer may send: the negotiated MSS less the headers. A larger
	/// data packet is refused before it is decrypted or buffered.
	pub(crate) max_recv_payload_size: PacketSize,

	/// The maximum flow size
	pub(crate) max_flow_size: PacketCount,

	/// Negotiated delay from local source time to peer delivery.
	pub send_tsbpd_latency: Duration,
	/// Delay from the peer's source timestamp to local delivery, negotiated for incoming media.
	pub recv_tsbpd_latency: Duration,

	/// Whether the local receiver may skip late data.
	pub too_late_packet_drop: bool,
	/// Whether the peer can skip late data we send.
	pub peer_too_late_packet_drop: bool,
	/// Last peer activity during connection establishment.
	pub(crate) peer_last_seen: Instant,

	/// How long the peer may stay silent before network I/O stops and buffered media drains.
	pub peer_idle_timeout: Duration,

	/// Size of the receive buffer, in packets
	pub recv_buffer_size: PacketCount,
	/// Size of the send buffer, in packets
	pub send_buffer_size: PacketCount,
	/// Stream identifier supplied by the caller, if any.
	pub stream_id: Option<String>,
	pub(crate) bandwidth: LiveBandwidthMode,
	pub(crate) statistics_interval: Duration,
}

/// Nonblocking transport for one established session.
///
/// Feed [`Self::handle_input`] one event at a time. After each send, delivery or statistics
/// report, immediately feed back its completion and process the next action. Only
/// [`Action::WaitForData`] asks you to wait. Recompute the deadline after each event,
/// even while shutting down. Keep driving until [`Action::Close`].
///
/// Alternatively, feed packets and data directly and run [`Self::check_timers`].
/// Drain [`Self::next_packet`] or [`Self::next_packet_with`] and stop if [`Self::is_open`] is false. Otherwise, call
/// [`Self::update_statistics`] if [`Self::should_update_statistics`] returns true and
/// drain [`Self::next_data`] before scheduling [`Self::next_timer`].
#[derive(Debug)]
pub struct DuplexConnection {
	settings: ConnectionSettings,
	/// The one direction media flows in, if the connection is encrypted.
	encrypted: Option<MediaDirection>,
	timers: Timers,
	handshake: Handshake,
	output: Output,
	sender: Sender,
	receiver: Receiver,
	stats: SocketStatistics,
	/// Whether the statistics timer fired since the driver last took a report.
	statistics_due: bool,
	status: ConnectionStatus,
}

/// One driver operation returned by [`DuplexConnection::handle_input`].
#[derive(Clone, Eq, PartialEq)]
pub enum Action<'a> {
	/// Deliver the message with its source time on the local clock, then report [`Input::DataReleased`].
	ReleaseData((Instant, Bytes)),
	/// Send the datagram to the given address, then report [`Input::PacketSent`].
	SendPacket((Packet, SocketAddr)),
	/// Read or copy this snapshot, then report [`Input::StatisticsUpdated`].
	UpdateStatistics(&'a SocketStatistics),
	/// Wait at most this duration for input. On expiry supply [`Input::Timer`], immediately if zero.
	WaitForData(Duration),
	/// All queued packets have been handed off. Discard this connection.
	Close,
}

/// An external event or completion that gives the connection another turn.
pub enum Input {
	/// Local source time and message to send, or `None` to finish sending and begin shutdown.
	Data(Option<(Instant, Bytes)>),
	/// Incoming datagram or receive error. Parse errors are counted and I/O errors start receive draining.
	Packet(ReceivePacketResult),
	/// The driver finished handling the released message.
	DataReleased,
	/// The driver finished handling the outgoing packet. This does not acknowledge peer receipt.
	PacketSent,
	/// The driver finished reading the statistics snapshot.
	StatisticsUpdated,
	/// The delay in [`Action::WaitForData`] elapsed.
	Timer,
}

/// What to do with a queued packet [`DuplexConnection::offer_packets`] offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Offer {
	Take,
	/// Never send this retransmission, which the peer's next NAK or a timeout offers again. Any
	/// other packet is taken.
	Refuse,
	/// Leave it queued, and offer nothing after it.
	Leave,
}

/// Media as logs show it: its time and length, never its bytes.
struct Media<'a>(&'a (Instant, Bytes));

impl Debug for Media<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:?} {} bytes", self.0.0, self.0.1.len())
	}
}

impl Debug for Input {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Input::Data(data) => f.debug_tuple("Data").field(&data.as_ref().map(Media)).finish(),
			Input::Packet(packet) => f.debug_tuple("Packet").field(packet).finish(),
			Input::DataReleased => f.write_str("DataReleased"),
			Input::PacketSent => f.write_str("PacketSent"),
			Input::StatisticsUpdated => f.write_str("StatisticsUpdated"),
			Input::Timer => f.write_str("Timer"),
		}
	}
}

impl Debug for Action<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Action::ReleaseData(data) => f.debug_tuple("ReleaseData").field(&Media(data)).finish(),
			Action::SendPacket(packet) => f.debug_tuple("SendPacket").field(packet).finish(),
			Action::UpdateStatistics(stats) => f.debug_tuple("UpdateStatistics").field(stats).finish(),
			Action::WaitForData(wait) => f.debug_tuple("WaitForData").field(wait).finish(),
			Action::Close => f.write_str("Close"),
		}
	}
}

impl DuplexConnection {
	/// Start a session from the completed caller or listener handshake.
	pub fn new(connection: Connection) -> DuplexConnection {
		let settings = connection.settings;
		let encrypted = connection.cipher.as_ref().map(|cipher| cipher.direction);
		let (send_cipher, receive_cipher) = match connection.cipher {
			Some(cipher) if cipher.direction == MediaDirection::Send => (Some(cipher), None),
			cipher => (None, cipher),
		};

		DuplexConnection {
			encrypted,
			handshake: connection.handshake,
			output: Output::new(&settings),
			status: ConnectionStatus::with_timeouts(settings.send_tsbpd_latency * 2, settings.recv_tsbpd_latency * 2),
			timers: Timers::new(
				settings.peer_last_seen,
				settings.statistics_interval,
				settings.peer_idle_timeout,
				&Rtt::initial(settings.rtt),
			),
			stats: SocketStatistics::new(),
			statistics_due: false,
			receiver: Receiver::new(&settings, receive_cipher),
			sender: Sender::new(&settings, send_cipher),
			settings,
		}
	}

	/// Consume one event, run due timers and return one action without waiting.
	///
	/// Completions advance the loop and carry no result. Report socket receive errors via
	/// [`Input::Packet`]. Even after shutdown begins, send any remaining packets before closing.
	pub fn handle_input(&mut self, now: Instant, input: Input) -> Action<'_> {
		self.debug(now, "input", &input);

		match input {
			Input::Data(data) => self.handle_data_input(now, data),
			Input::Packet(packet) => self.handle_packet_input(now, packet),
			_ => {}
		};

		let action = if self.should_close(now) {
			self.next_packet(now).map_or(Action::Close, Action::SendPacket)
		} else if self.should_update_statistics(now) {
			self.update_statistics(now);
			Action::UpdateStatistics(&self.stats)
		} else if let Some(packet) = self.next_packet(now) {
			Action::SendPacket(packet)
		} else if let Some(data) = self.next_data(now) {
			Action::ReleaseData(data)
		} else {
			Action::WaitForData(self.next_timer(now, true) - now)
		};

		self.debug(now, "action", &action);
		action
	}

	/// Whether the protocol is still active, including while draining. Queued packets may outlive it.
	pub fn is_open(&self) -> bool {
		self.status.is_open()
	}

	/// The first event that started closing the connection, or `None` before shutdown begins.
	///
	/// The cause stays the same while draining and after close. For example, a peer
	/// idle timeout during a local shutdown leaves the cause as [`Close::Local`].
	pub fn close_cause(&self) -> Option<Close> {
		self.status.close_cause()
	}

	/// Return the parameters used to initialize this connection.
	pub fn settings(&self) -> &ConnectionSettings {
		&self.settings
	}

	/// The keys of whichever direction owns them.
	#[cfg(test)]
	pub(crate) fn stream_keys(&self) -> Option<&crate::protocol::encryption::stream::StreamEncryptionKeys> {
		self.sender.stream_keys().or(self.receiver.decryption.stream_keys())
	}

	/// Panics if the send or receive buffer escapes its own capacity or ordering.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.sender.assert_bounded();
		self.receiver.arq.assert_bounded();
	}

	/// How many more packets the receive buffer has room for.
	#[cfg(test)]
	pub(crate) fn receive_buffer_available(&self) -> usize {
		self.receiver.arq.buffer_available()
	}

	/// Refresh elapsed time and buffer measurements in [`Self::statistics`] at `now`.
	pub fn update_statistics(&mut self, now: Instant) {
		self.stats = self.snapshot(now);
	}

	/// The counters so far, with the elapsed time and buffers measured at `now`.
	pub(crate) fn snapshot(&self, now: Instant) -> SocketStatistics {
		SocketStatistics {
			elapsed_time: now - self.settings.socket_start_time,
			tx_buffered_time: self.sender.tx_buffered_time(),
			tx_buffered_data: self.sender.tx_buffered_packets(),
			tx_buffered_bytes: self.sender.tx_buffered_bytes(),
			rx_acknowledged_time: self.receiver.rx_acknowledged_time(),
			..self.stats.clone()
		}
	}

	/// Dequeue and count one outgoing datagram and destination, or return `None` if the queue is empty.
	pub fn next_packet(&mut self, now: Instant) -> Option<(Packet, SocketAddr)> {
		self.next_packet_with(now, |_| true)
	}

	/// [`next_packet`](Self::next_packet), first offering each retransmission to `retransmit`.
	///
	/// A retransmission it refuses is never sent and counts nowhere, as if the network lost it,
	/// so the peer's next NAK or the retransmission timeout offers it again until it is too late
	/// to deliver. A driver that budgets what it sends, such as a rate cap, charges each repair
	/// here or refuses it, so a peer reporting losses can't make it send more than the budget.
	pub fn next_packet_with(
		&mut self,
		now: Instant,
		mut retransmit: impl FnMut(&DataPacket) -> bool,
	) -> Option<(Packet, SocketAddr)> {
		let packet = self.offer_packets(now, |packet| match packet {
			Packet::Data(d) if d.retransmitted && !retransmit(d) => Offer::Refuse,
			_ => Offer::Take,
		})?;
		Some((packet, self.settings.remote))
	}

	/// Offer queued packets to `offer` in turn until it takes one, which is dequeued and counted.
	/// Returns `None` once the queue is empty or `offer` leaves a packet in it.
	pub(crate) fn offer_packets(&mut self, now: Instant, mut offer: impl FnMut(&Packet) -> Offer) -> Option<Packet> {
		if let Some(response) = self.handshake.take_unsent() {
			self.output.send_control_first(now, response);
		}
		let mut refused = false;
		let p = loop {
			let Some(p) = self.output.next_packet() else {
				if refused {
					self.output.ensure_alive(now);
					if !self.output.is_empty() {
						continue;
					}
				}
				return None;
			};
			let offer = offer(p);
			if offer == Offer::Leave {
				return None;
			}
			let p = self.output.pop_packet()?;
			match &p {
				Packet::Data(d) if d.retransmitted && offer == Offer::Refuse => {
					refused = true;
					self.sender.refuse_retransmission(d, now);
					self.debug(now, "refused", &p);
					// Reuse exactly the slot this repair spent. Unused slots expire here.
					if self.is_open() && self.status.local_drain_deadline().is_none() {
						self.pace(now, 1);
					}
				}
				Packet::Data(d) if d.retransmitted => {
					self.output.sent_retransmission(now);
					break p;
				}
				_ => break p,
			}
		};
		self.stats.tx_all_packets += 1;
		self.stats.tx_all_bytes += u64::try_from(p.wire_size()).unwrap();

		// payload length + (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT)
		match &p {
			Packet::Data(d) => {
				let wire_size = u64::try_from(d.wire_size()).unwrap();
				self.stats.tx_data += 1;
				self.stats.tx_bytes += wire_size;
				if d.retransmitted {
					self.stats.tx_retransmit_data += 1;
					self.stats.tx_retransmit_bytes += wire_size;
				} else {
					self.stats.tx_unique_data += 1;
				}
			}
			Packet::Control(c) => match c.control_type {
				ControlTypes::Ack(ref a) => {
					self.stats.tx_ack += 1;
					if matches!(a, Acknowledgement::Lite(_)) {
						self.stats.tx_light_ack += 1;
					}
				}
				ControlTypes::Nak(_) => {
					self.stats.tx_nak += 1;
				}
				ControlTypes::Ack2(_) => {
					self.stats.tx_ack2 += 1;
				}
				_ => {}
			},
		}
		self.debug(now, "send", &p);
		Some(p)
	}

	/// Whether packets wait for [`Self::next_packet`].
	pub(crate) fn has_output(&self) -> bool {
		!self.output.is_empty() || self.handshake.is_unsent()
	}

	/// Whether the handshake keyed this side to receive only, so sending media aborts it.
	pub(crate) fn is_receive_only(&self) -> bool {
		self.encrypted == Some(MediaDirection::Receive)
	}

	/// When the oldest message held is due for release, or for skipping what never arrived.
	pub(crate) fn next_release(&self) -> Option<Instant> {
		self.receiver.arq.next_message_release_time()
	}

	/// Take a complete message due at `now` and its source time, skipping lost data. Returns `None` if none is ready.
	pub fn next_data(&mut self, now: Instant) -> Option<(Instant, Bytes)> {
		if !self.is_open() {
			return None;
		}
		loop {
			let result = self.receiver.arq.pop_next_message(now);
			self.stats.record_receiver_drops(self.receiver.arq.permanent_drops());
			match result {
				Ok(Some(data)) => {
					self.debug(now, "output", &Media(&data));
					return Some(data);
				}
				Err(error) => {
					self.debug(now, "output", &error);
				}
				_ => return None,
			}
		}
	}

	fn sender_playout(&self) -> Option<Instant> {
		self.status.sender_deadline()?;
		self.sender.playout_deadline(
			self.settings
				.send_tsbpd_latency
				.saturating_add(self.handshake.response_delay()),
		)
	}

	/// When the connection next needs a turn: the earliest deadline it schedules, each from the
	/// state that arms it, so a quiet connection sleeps until something is due. A driver with no
	/// room for released data passes `releasing: false`, so a message waiting for that room
	/// doesn't wake it until then.
	pub fn next_timer(&self, now: Instant, releasing: bool) -> Instant {
		if !self.is_open() {
			return now;
		}
		let next_message = releasing
			.then(|| self.receiver.arq.next_message_release_time())
			.flatten();
		if let Some(deadline) = self.status.local_drain_deadline() {
			if self.receiver.is_drained() {
				return now;
			}
			return next_message.map_or(deadline, |release| release.min(deadline)).max(now);
		}
		let busy = self.sender.has_packets_to_send(now, self.status.sender_deadline());
		let deadlines = [
			Some(self.timers.next_peer_idle()),
			Some(self.timers.next_statistics()),
			(!self.output.has_retransmission()).then(|| self.output.next_keepalive()),
			self.receiver.has_loss().then(|| self.timers.next_nak()),
			(self.receiver.arq.unacked_packet_count() > 0).then(|| self.timers.next_full_ack()),
			self.timers.next_snd(busy),
			// A due deadline makes the sender busy, so pacing then decides when it is served.
			(!busy).then(|| self.sender.next_deadline(now)).flatten(),
			next_message,
			self.status.next_check(
				now,
				self.sender_playout(),
				self.sender.is_flushed(),
				self.receiver.is_drained(),
				self.output.is_empty(),
			),
		];
		deadlines
			.into_iter()
			.flatten()
			.min()
			.map_or(now, |deadline| deadline.max(now))
	}

	/// Run due timers and check for closure. Drain [`Self::next_packet`] even if this returns true.
	pub fn should_close(&mut self, now: Instant) -> bool {
		if !self.is_open() {
			true
		} else {
			self.check_timers(now);
			!self.is_open()
		}
	}

	/// Whether a statistics report is due, which a driver takes once with
	/// [`update_statistics`](Self::update_statistics). A report [`check_timers`](Self::check_timers)
	/// found due waits here until then.
	pub fn should_update_statistics(&mut self, now: Instant) -> bool {
		self.check_statistics(now);
		std::mem::take(&mut self.statistics_due)
	}

	fn check_statistics(&mut self, now: Instant) {
		if self.timers.check_statistics(now).is_some() {
			self.statistics_due = true;
		}
	}

	/// Borrow the counters and the last measurements from [`Self::update_statistics`].
	pub fn statistics(&self) -> &SocketStatistics {
		&self.stats
	}

	fn pace(&mut self, now: Instant, slots: u32) {
		self.sender().on_snd_event(now, slots);
		// Idle immediately so work queued before the next poll cannot bank credit.
		if !self.sender.has_packets_to_send(now, self.status.sender_deadline()) {
			self.timers.check_snd(now, false);
		}
	}

	/// Run the timers due at `now` and return [`next_timer`](Self::next_timer) for a driver with
	/// room for released data; one without room asks `next_timer(now, false)` instead.
	pub fn check_timers(&mut self, now: Instant) -> Instant {
		self.run_timers(now);
		self.next_timer(now, true)
	}

	/// Run the timers due at `now`.
	pub(crate) fn run_timers(&mut self, now: Instant) {
		self.handshake.on_driver_turn(now);
		if !self.is_open() {
			return;
		}
		if self.timers.peer_idle_expired(now) && self.status.local_drain_deadline().is_none() {
			self.on_peer_idle_timeout(now);
		}
		if self.status.local_drain_deadline().is_some() {
			if self
				.status
				.check_receive_close_timeout(now, self.receiver.is_drained(), self.settings.local_sockid)
			{
				self.receiver().on_close_timeout();
			}
			return;
		}
		self.check_statistics(now);
		if self.timers.check_full_ack(now).is_some() {
			self.receiver().on_full_ack_event(now);
		}
		if self.timers.check_nak(now).is_some() {
			self.receiver().on_nak_event(now);
		}
		let busy = self.sender.has_packets_to_send(now, self.status.sender_deadline());
		if let Some(elapsed_periods) = self.timers.check_snd(now, busy) {
			self.pace(now, elapsed_periods);
			if !self.is_open() {
				return;
			}
		}

		if self
			.status
			.check_receive_close_timeout(now, self.receiver.is_drained(), self.settings.local_sockid)
		{
			self.receiver().on_close_timeout();
		}
		if self.status.check_sender_shutdown(
			now,
			self.sender_playout(),
			self.sender.is_flushed(),
			self.receiver.is_drained(),
			self.output.is_empty(),
		) {
			self.output.send_control(now, ControlTypes::Shutdown);
		}

		if !self.output.has_retransmission() {
			self.output.ensure_alive(now);
		}
	}

	/// Queue timestamped media or signal end of input with `None`. Sending on an encrypted
	/// receive-only connection aborts it. Closed connections and local drains ignore new input.
	/// A full send buffer evicts data and counts the loss in [`SocketStatistics::tx_dropped_data`].
	pub fn handle_data_input(&mut self, now: Instant, data: Option<(Instant, Bytes)>) {
		self.handshake.on_driver_turn(now);
		if !self.is_open() || self.status.local_drain_deadline().is_some() {
			return;
		}
		self.debug(now, "input", &data.as_ref().map(Media));
		match data {
			Some(_) if self.encrypted == Some(MediaDirection::Receive) => self.abort(now),
			Some(item) => {
				self.sender().handle_data(now, item);
			}
			None => {
				self.handle_data_stream_close(now);
			}
		}
	}

	/// Process a datagram without waiting. Malformed packets count as parse errors and a socket
	/// error starts draining the receiver. A packet arriving after the idle deadline cannot revive the peer.
	pub fn handle_packet_input(&mut self, now: Instant, packet: ReceivePacketResult) {
		self.handshake.on_driver_turn(now);
		if !self.is_open() || self.status.local_drain_deadline().is_some() {
			return;
		}
		if self.timers.peer_idle_expired(now) {
			self.on_peer_idle_timeout(now);
			return;
		}
		self.debug(now, "packet", &packet);
		use ReceivePacketError::*;
		match packet {
			Ok(packet) => self.handle_packet(now, packet),
			Err(Io(error)) => self.handle_socket_close(now, error),
			Err(Parse(e)) => {
				self.stats.rx_parse_errors += 1;
				self.debug(now, "malformed packet", &e);
			}
		}
	}

	fn handle_data_stream_close(&mut self, now: Instant) {
		self.info(now, "closed data", &());
		self.status.on_data_stream_closed(now);
	}

	fn handle_socket_close(&mut self, now: Instant, error: io::Error) {
		self.warn(now, "closed socket", &error);
		self.status.on_socket_closed(now);
	}

	/// Close at once, telling the peer unless the network is already gone. Does nothing once closed.
	///
	/// A caller whose response has yet to leave is refused instead: a SHUTDOWN means nothing to it
	/// before that, and after it, it would think it connected.
	pub(crate) fn abort(&mut self, now: Instant) {
		if !self.is_open() {
			return;
		}
		if let Some(rejection) = self.handshake.take_rejection(CoreRejectReason::Close.into()) {
			self.output.clear();
			self.output.send_control(now, rejection);
		} else if self.status.local_drain_deadline().is_none() {
			self.output.shutdown(now);
		}
		self.status.close();
	}

	/// Stop network traffic without another packet, dropping any queued, and let the receiver
	/// drain what arrived.
	pub(crate) fn disconnect(&mut self, now: Instant) {
		self.output.clear();
		self.handshake.take_unsent();
		if self.is_open() && self.status.local_drain_deadline().is_none() {
			self.receiver().on_peer_gone();
			self.status.disconnect(now);
		}
	}

	/// Stop network traffic and let the receiver drain buffered messages after peer silence.
	pub fn on_peer_idle_timeout(&mut self, now: Instant) {
		self.output.shutdown(now);
		self.receiver().on_peer_gone();
		self.status.peer_idle(now);
	}

	fn handle_packet(&mut self, now: Instant, (packet, from): (Packet, SocketAddr)) {
		if from != self.settings.remote {
			self.unsolicited(now, "invalid address", &(packet, from));
			return;
		}

		// A caller still waiting for the conclusion response does not know our socket ID.
		if let Packet::Control(ControlPacket {
			dest_sockid: SocketId(0),
			control_type: ControlTypes::Handshake(request),
			..
		}) = &packet
			&& let Handshake::Listener(control, _) = &self.handshake
			&& let ControlTypes::Handshake(response) = control.as_ref()
			&& request.shake_type == ShakeType::Conclusion
			&& request.socket_id == self.settings.remote_sockid
			&& request.init_seq_num == self.settings.init_seq_num
			&& request.syn_cookie == response.syn_cookie
		{
			self.timers.peer_received(now);
			// One still to be sent answers this too.
			if !self.handshake.is_unsent() {
				self.output.send_control(now, ControlTypes::Handshake(response.clone()));
			}
			return;
		}

		if self.settings.local_sockid != packet.dest_sockid() {
			self.unsolicited(now, "invalid socket id", &(packet, from));
			return;
		}

		self.timers.peer_received(now);

		self.stats.rx_all_packets += 1;
		self.stats.rx_all_bytes += u64::try_from(packet.wire_size()).unwrap();
		match packet {
			Packet::Data(_) if self.encrypted == Some(MediaDirection::Send) => self.abort(now),
			Packet::Data(data) => self.receiver().handle_data_packet(now, data),
			Packet::Control(control) => self.handle_control_packet(now, control),
		}
	}

	fn handle_control_packet(&mut self, now: Instant, control: ControlPacket) {
		self.receiver().synchronize_clock(now, control.timestamp);

		use ControlTypes::*;
		match control.control_type {
			// sender-responsible packets
			Ack(ack) => self.sender().handle_ack_packet(now, ack),
			DropRequest { range, .. } => self.receiver().handle_drop_request(now, range),
			Handshake(_) => self.handle_handshake_packet(now),
			Nak(nak) => self.sender().handle_nak_packet(now, nak),
			// receiver-responsible
			Ack2(seq_num) => self.receiver().handle_ack2_packet(now, seq_num),
			// both
			Shutdown => self.status.handle_shutdown_packet(now, self.settings.local_sockid),
			// neither--this exists just to keep the connection alive
			KeepAlive => {}
			// libsrt sends a delay warning only to its file congestion controller, and a peer
			// error only when a file transfer fails, so live mode has nothing to do for either.
			CongestionWarning | PeerError(_) => self.unsolicited(now, "ignored control", &control),
			Srt(s) => self.handle_srt_control_packet(now, s),
		}
	}

	/// A listener repeats its response to a peer's handshake on an open connection.
	fn handle_handshake_packet(&mut self, now: Instant) {
		if let Handshake::Listener(control, _) = &self.handshake {
			self.output.send_control(now, control.as_ref().clone());
		}
	}

	fn handle_srt_control_packet(&mut self, now: Instant, pack: SrtControlPacket) {
		use self::SrtControlPacket::*;
		match pack {
			HandshakeRequest(_) | HandshakeResponse(_) => self.unsolicited(now, "handshake", &pack),
			KeyRefreshRequest(_) if self.encrypted == Some(MediaDirection::Send) => {}
			KeyRefreshRequest(keying_material) => self.receiver().handle_key_refresh_request(now, *keying_material),
			KeyRefreshResponse(keying_material) => self.sender().handle_key_refresh_response(*keying_material),
			Reject | StreamId(_) => self.unsolicited(now, "unexpected SRT control", &pack),
		}
	}

	fn sender(&mut self) -> SenderContext<'_> {
		SenderContext::new(
			&mut self.status,
			&mut self.timers,
			&mut self.output,
			&mut self.stats,
			&mut self.sender,
		)
	}

	fn receiver(&mut self) -> ReceiverContext<'_> {
		ReceiverContext::new(&mut self.timers, &mut self.output, &mut self.stats, &mut self.receiver)
	}

	fn debug(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::debug!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	fn info(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::info!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	/// Count and ignore a packet the peer, or anyone spoofing it, had no business sending; at
	/// debug, since a sprayer would otherwise fill the log.
	fn unsolicited(&mut self, now: Instant, tag: &str, detail: &impl Debug) {
		self.stats.rx_unsolicited += 1;
		self.debug(now, tag, detail);
	}

	fn warn(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::warn!(
			elapsed = ?TimeSpan::from_interval(self.settings.socket_start_time, now),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
