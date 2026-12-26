//! The transport of an open connection, once its handshake is over.

mod status;
use status::ConnectionStatus;

use std::{
	fmt::{self, Debug},
	net::SocketAddr,
	time::Duration,
};

use bytes::Bytes;

use super::Reason;
use crate::{
	Instant,
	access::CoreRejectReason,
	options::*,
	packet::*,
	protocol::{
		handshake::Handshake,
		output::Output,
		receiver::{Receiver, ReceiverContext},
		sender::{Action as MediaAction, Sender, SenderContext},
		time::{Rtt, TimeBase, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

/// A completed handshake. Pass it to [`Engine::new`] to start exchanging media.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Opened {
	/// Parameters agreed during the handshake and local buffering policy.
	pub(crate) settings: ConnectionSettings,
	/// The keys, if the connection is encrypted, which only its media direction gets.
	pub(crate) cipher: Option<CipherSettings>,
	pub(crate) handshake: Handshake,
}

/// Negotiated transport parameters and local limits for one peer.
#[derive(Debug, Eq, PartialEq, Clone)]
pub(crate) struct ConnectionSettings {
	/// Peer address for outgoing datagrams and incoming source checks.
	pub(crate) remote: SocketAddr,

	/// The socket id of the UDT entity on the other side
	pub(crate) remote_sockid: SocketId,

	/// The local UDT socket id
	pub(crate) local_sockid: SocketId,

	/// The time that this socket started at, used to develop timestamps
	/// This is precisely the time that the Initiator sends the first packet (or an approximation if not the initiator, assuming symmetrical latency)
	pub(crate) socket_start_time: Instant,

	/// The peer's clock, as its conclusion read when it arrived.
	pub(crate) peer_clock: TimeBase,

	/// Initial round-trip time. The caller measures it during the handshake. The listener uses 100 ms.
	pub(crate) rtt: Duration,

	/// The first sequence number that will be sent/received
	pub(crate) init_seq_num: SeqNumber,

	/// Maximum outgoing payload in bytes per packet. Larger messages are split.
	pub(crate) max_payload_size: PacketSize,

	/// The largest payload the peer may send: the negotiated MSS less the headers. A larger
	/// data packet is refused before it is decrypted or buffered.
	pub(crate) max_recv_payload_size: PacketSize,

	/// The maximum flow size
	pub(crate) max_flow_size: PacketCount,

	/// Negotiated delay from local source time to peer delivery.
	pub(crate) send_tsbpd_latency: Duration,
	/// Delay from the peer's source timestamp to local delivery, negotiated for incoming media.
	pub(crate) recv_tsbpd_latency: Duration,

	/// Whether the local receiver may skip late data.
	pub(crate) too_late_packet_drop: bool,
	/// Whether the peer can skip late data we send.
	pub(crate) peer_too_late_packet_drop: bool,
	/// Last peer activity during connection establishment.
	pub(crate) peer_last_seen: Instant,

	/// How long the peer may stay silent before network I/O stops and buffered media drains.
	pub(crate) peer_idle_timeout: Duration,

	/// Size of the receive buffer, in packets
	pub(crate) recv_buffer_size: PacketCount,
	/// Size of the send buffer, in packets
	pub(crate) send_buffer_size: PacketCount,
}

/// The transport of one open connection, which [`Connection`](super::Connection) drives.
#[derive(Debug)]
pub(crate) struct Engine {
	settings: ConnectionSettings,
	/// The one direction media flows in, if the connection is encrypted.
	encrypted: Option<MediaDirection>,
	timers: Timers,
	handshake: Handshake,
	handshake_retry: Option<Instant>,
	output: Output,
	sender: Sender,
	receiver: Receiver,
	stats: SocketStatistics,
	status: ConnectionStatus,
}

/// Media as logs show it: its time and length, never its bytes.
struct Media<'a>(&'a (Instant, Bytes));

impl Debug for Media<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{:?} {} bytes", self.0.0, self.0.1.len())
	}
}

impl Engine {
	/// Start a session from the completed caller or listener handshake.
	pub(crate) fn new(opened: Opened) -> Self {
		let settings = opened.settings;
		let encrypted = opened.cipher.as_ref().map(|cipher| cipher.direction);
		let (send_cipher, receive_cipher) = match opened.cipher {
			Some(cipher) if cipher.direction == MediaDirection::Send => (Some(cipher), None),
			cipher => (None, cipher),
		};

		Self {
			encrypted,
			handshake: opened.handshake,
			handshake_retry: None,
			output: Output::new(&settings),
			status: ConnectionStatus::new(settings.send_tsbpd_latency * 2, settings.recv_tsbpd_latency * 2),
			timers: Timers::new(
				settings.peer_last_seen,
				settings.peer_idle_timeout,
				&Rtt::initial(settings.rtt),
				Sender::initial_period(settings.max_payload_size),
			),
			stats: SocketStatistics::new(),
			receiver: Receiver::new(&settings, receive_cipher),
			sender: Sender::new(&settings, send_cipher),
			settings,
		}
	}

	/// Whether the protocol is still active, including while draining. Queued packets may outlive it.
	pub(crate) fn is_open(&self) -> bool {
		self.status.is_open()
	}

	/// Why the connection is closing or closed, or `None` before either.
	pub(crate) fn close_cause(&self) -> Option<Reason> {
		self.status.close_cause()
	}

	/// Return the parameters used to initialize this connection.
	pub(crate) fn settings(&self) -> &ConnectionSettings {
		&self.settings
	}

	/// The keys of whichever direction owns them.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn stream_keys(&self) -> Option<&crate::protocol::encryption::stream::StreamEncryptionKeys> {
		self.sender.stream_keys().or(self.receiver.decryption.stream_keys())
	}

	/// Panics if the send or receive buffer escapes its own capacity or ordering.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.sender.assert_bounded();
		self.output.assert_bounded();
		self.receiver.arq.assert_bounded();
	}

	/// How many more packets the receive buffer has room for.
	#[cfg(test)]
	pub(crate) fn receive_buffer_available(&self) -> usize {
		self.receiver.arq.buffer_available()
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

	/// Append a single UDP payload that fits the current segment. Return
	/// the repair bytes charged to this batch, or None to end it.
	pub(super) fn transmit(&mut self, now: Instant, budget: u64, room: usize, buf: &mut Vec<u8>) -> Option<u64> {
		if self.takes_input() && self.timers.peer_idle_expired(now) {
			self.on_peer_idle_timeout(now);
		}
		if let Some(response) = self.handshake.take_unsent() {
			self.output.send_control_first(now, response);
		}
		if self.status.sending() {
			self.sender().expire(now);
			self.timers.advance_snd(now, self.sender.ready());
		}
		let sent = self.write_packet(now, budget, room, buf);
		self.timers.trim_snd(self.sender.ready());
		sent
	}

	fn write_packet(&mut self, now: Instant, budget: u64, room: usize, buf: &mut Vec<u8>) -> Option<u64> {
		if self.output.is_empty() && self.status.sending() && self.timers.can_send() {
			match self.sender.transmit(now, self.status.sender_deadline(), budget, room) {
				MediaAction::Leave => return None,
				MediaAction::Idle => {}
				MediaAction::Close => self.abort(now, Reason::Protocol),
				MediaAction::Announce(km) => self.output.send_control(
					now,
					ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(Box::new(km))),
				),
				MediaAction::Data(data) => {
					data.serialize(buf);
					let bytes = data.wire_size() as u64;
					self.timers.sent();
					self.output.sent(now);
					self.stats.tx_all_packets += 1;
					self.stats.tx_all_bytes += bytes;
					self.stats.tx_data += 1;
					self.stats.tx_bytes += bytes;
					tracing::debug!(socket_id = ?self.settings.local_sockid, ?data, "send");
					if data.retransmitted {
						self.stats.tx_retransmit_data += 1;
						self.stats.tx_retransmit_bytes += bytes;
						return Some(data.payload.len() as u64);
					}
					self.stats.tx_unique_data += 1;
					self.stats.tx_encrypted_data += u64::from(data.encryption != DataEncryption::None);
					return Some(0);
				}
			}
		}
		if self.output.is_empty() && self.status.sending() && now >= self.output.next_keepalive() {
			self.output.send_control(now, ControlTypes::KeepAlive);
		}
		let control = self.output.next_packet()?;
		let start = buf.len();
		control.serialize(buf);
		if buf.len() - start > room {
			buf.truncate(start);
			return None;
		}
		let packet = self.output.pop_packet().expect("control serialized");
		self.output.sent(now);
		self.stats.tx_all_packets += 1;
		self.stats.tx_all_bytes += packet.wire_size() as u64;
		match &packet.control_type {
			ControlTypes::Ack(ack) => {
				self.stats.tx_ack += 1;
				self.stats.tx_light_ack += u64::from(matches!(ack, Acknowledgement::Lite(_)));
			}
			ControlTypes::Nak(_) => self.stats.tx_nak += 1,
			ControlTypes::Ack2(_) => self.stats.tx_ack2 += 1,
			ControlTypes::Handshake(_) => self.handshake_retry = Some(now.saturating_add(super::dial::RETRY / 2)),
			_ => {}
		}
		self.debug(now, "send", &packet);
		Some(0)
	}

	#[cfg(test)]
	fn next_packet(&mut self, now: Instant) -> Option<Packet> {
		let mut buf = Vec::new();
		self.transmit(now, u64::MAX, super::MAX_TRANSMIT, &mut buf)?;
		Some(Packet::parse(&mut &buf[..], false).unwrap())
	}

	/// Whether packets wait to be sent.
	pub(crate) fn has_output(&self) -> bool {
		!self.output.is_empty() || self.handshake.is_unsent()
	}

	/// Whether the handshake keyed this side to receive only, so it sends no media.
	pub(crate) fn is_receive_only(&self) -> bool {
		self.encrypted == Some(MediaDirection::Receive)
	}

	/// When the oldest message held is due for release, or for skipping what never arrived.
	pub(crate) fn next_release(&self) -> Option<Instant> {
		self.receiver.arq.next_message_release_time()
	}

	/// Take a complete message due at `now` and its source time, skipping lost data. Returns `None` if none is ready.
	pub(crate) fn next_data(&mut self, now: Instant) -> Option<(Instant, Bytes)> {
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
		self.sender.playout_deadline(self.settings.send_tsbpd_latency)
	}

	/// When the connection next needs a turn: the earliest deadline it schedules, each from the
	/// state that arms it, so a quiet connection sleeps until something is due. A driver with no
	/// room for released data passes `releasing: false`, so a message waiting for that room
	/// doesn't wake it until then.
	pub(crate) fn next_timer(&self, now: Instant, releasing: bool) -> Instant {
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
		let busy = self.status.sending() && self.sender.has_packets_to_send(now, self.status.sender_deadline());
		let deadlines = [
			Some(self.timers.next_peer_idle()),
			(self.status.sending() && self.output.is_empty()).then(|| self.output.next_keepalive()),
			self.receiver.has_loss().then(|| self.timers.next_nak()),
			(self.receiver.arq.unacked_packet_count() > 0).then(|| self.timers.next_full_ack()),
			busy.then(|| self.timers.next_snd(now, self.sender.ready())),
			// A due deadline makes the sender busy, so pacing then decides when it is served.
			(self.status.sending() && !busy)
				.then(|| self.sender.next_deadline(now))
				.flatten(),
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

	/// Run the timers due at `now`.
	pub(crate) fn run_timers(&mut self, now: Instant) {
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
		if self.timers.check_full_ack(now).is_some() {
			self.receiver().on_full_ack_event(now);
		}
		if self.timers.check_nak(now).is_some() {
			self.receiver().on_nak_event(now);
		}
		self.sender().expire(now);
		self.timers.advance_snd(now, self.sender.ready());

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
	}

	/// Queue `payload` for the peer to play a latency after `at`. Does nothing once closed or draining.
	/// A full send buffer evicts data and counts the loss in [`SocketStatistics::tx_dropped_data`].
	pub(crate) fn send(&mut self, now: Instant, at: Instant, payload: Bytes) {
		if !self.takes_input() {
			return;
		}
		let media = (at, payload);
		self.debug(now, "input", &Media(&media));
		self.sender().handle_data(now, media);
	}

	/// End the outgoing media and begin shutdown, once.
	pub(crate) fn close(&mut self, now: Instant) {
		if self.takes_input() {
			self.info(now, "closed data", &());
			self.status.on_data_stream_closed(now);
		}
	}

	/// Whether the application and the network still reach the protocol: it is neither closed nor
	/// draining what it already holds.
	fn takes_input(&self) -> bool {
		self.is_open() && self.status.local_drain_deadline().is_none()
	}

	/// Take a datagram `from` sent. A malformed one is counted, and one arriving after the idle
	/// deadline cannot revive the peer.
	pub(crate) fn handle(&mut self, now: Instant, packet: Result<Packet, PacketParseError>, from: SocketAddr) {
		if !self.takes_input() {
			return;
		}
		if self.timers.peer_idle_expired(now) {
			self.on_peer_idle_timeout(now);
			return;
		}
		self.debug(now, "packet", &packet);
		match packet {
			Ok(packet) => self.handle_packet(now, packet, from),
			Err(error) => {
				self.stats.rx_parse_errors += 1;
				self.debug(now, "malformed packet", &error);
			}
		}
	}

	/// Close at once for `reason`, telling the peer unless the network is already gone. Does nothing
	/// once closed.
	///
	/// A caller whose response has yet to leave is refused instead: a SHUTDOWN means nothing to it
	/// before that, and after it, it would think it connected.
	pub(crate) fn abort(&mut self, now: Instant, reason: Reason) {
		if !self.is_open() {
			return;
		}
		if let Some(rejection) = self.handshake.take_rejection(CoreRejectReason::Close.into()) {
			self.output.clear();
			self.output.send_control(now, rejection);
		} else if self.status.local_drain_deadline().is_none() {
			self.output.shutdown(now);
		}
		self.status.close(reason);
	}

	/// Stop network traffic without another packet, dropping any queued, and let the receiver
	/// drain what arrived.
	pub(crate) fn disconnect(&mut self, now: Instant) {
		self.output.clear();
		self.handshake.take_unsent();
		if self.takes_input() {
			self.receiver().on_peer_gone();
			self.status.disconnect(now);
		}
	}

	/// Stop network traffic and let the receiver drain buffered messages after peer silence.
	fn on_peer_idle_timeout(&mut self, now: Instant) {
		self.output.shutdown(now);
		self.receiver().on_peer_gone();
		self.status.peer_idle(now);
	}

	fn handle_packet(&mut self, now: Instant, packet: Packet, from: SocketAddr) {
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
			&& let Handshake::Listener { response, .. } = &self.handshake
			&& let ControlTypes::Handshake(response) = response.as_ref()
			&& request.shake_type == ShakeType::Conclusion
			&& request.socket_id == self.settings.remote_sockid
			&& request.init_seq_num == self.settings.init_seq_num
			&& request.syn_cookie == response.syn_cookie
		{
			self.timers.peer_received(now);
			self.sender.peer_received();
			self.handle_handshake_packet(now);
			return;
		}

		if self.settings.local_sockid != packet.dest_sockid() {
			self.unsolicited(now, "invalid socket id", &(packet, from));
			return;
		}

		self.timers.peer_received(now);
		self.sender.peer_received();

		self.stats.rx_all_packets += 1;
		self.stats.rx_all_bytes += u64::try_from(packet.wire_size()).unwrap();
		match packet {
			Packet::Data(_) if self.encrypted == Some(MediaDirection::Send) => self.abort(now, Reason::Protocol),
			Packet::Data(data) => self.receiver().handle_data_packet(now, data),
			Packet::Control(control) => self.handle_control_packet(now, control),
		}
	}

	fn handle_control_packet(&mut self, now: Instant, control: ControlPacket) {
		use ControlTypes::*;
		match control.control_type {
			// sender-responsible packets
			Ack(ack) => self.sender().handle_ack_packet(now, ack),
			DropRequest { range, .. } => self.receiver().handle_drop_request(now, range),
			Handshake(_) => self.handle_handshake_packet(now),
			Nak(nak) => self.sender().handle_nak_packet(now, nak),
			// receiver-responsible
			Ack2(seq_num) => self.receiver().handle_ack2_packet(now, control.timestamp, seq_num),
			// both
			Shutdown => self.status.handle_shutdown_packet(now, self.settings.local_sockid),
			// This keeps the connection alive, and our idea of the peer's clock current.
			KeepAlive => self.receiver().sample_drift(now, control.timestamp),
			// libsrt sends a delay warning only to its file congestion controller, and a peer
			// error only when a file transfer fails, so live mode has nothing to do for either.
			CongestionWarning | PeerError(_) => self.unsolicited(now, "ignored control", &control),
			Srt(s) => self.handle_srt_control_packet(now, s),
		}
	}

	/// A listener repeats its response to a peer's handshake on an open connection.
	fn handle_handshake_packet(&mut self, now: Instant) {
		if let Handshake::Listener { response, sent: true } = &self.handshake
			&& self.handshake_retry.is_some_and(|retry| now >= retry)
		{
			// Both paths share one reply. Leave half the caller retry
			// interval for acceptance delay and network jitter.
			self.handshake_retry = None;
			self.output.send_control(now, response.as_ref().clone());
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
		SenderContext::new(&mut self.timers, &mut self.output, &mut self.stats, &mut self.sender)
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
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
