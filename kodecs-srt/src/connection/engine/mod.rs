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
	api,
	instant::duration,
	options::*,
	packet::*,
	protocol::{
		receiver::Receiver,
		sender::{
			Sender,
			buffer::{Action, Loss},
		},
		time::{Rtt, TimeBase, Timers},
	},
	settings::CipherSettings,
	statistics::SocketStatistics,
};

/// A completed handshake. Pass it to [`Engine::new`] to start exchanging media.
#[derive(Eq, PartialEq)]
pub(crate) struct Opened {
	/// Parameters agreed during the handshake and local buffering policy.
	pub(crate) settings: ConnectionSettings,
	/// The keys, if the connection is encrypted, which only its media direction gets.
	pub(crate) cipher: Option<CipherSettings>,
	/// A listener's response, which tells the caller that it is connected.
	pub(crate) response: Option<HandshakeControlInfo>,
}

impl Debug for Opened {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		// The response can carry key material.
		f.debug_struct("Opened")
			.field("settings", &self.settings)
			.finish_non_exhaustive()
	}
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
pub(crate) struct Engine {
	settings: ConnectionSettings,
	/// The one direction media flows in, if the connection is encrypted.
	encrypted: Option<MediaDirection>,
	timers: Timers,
	/// A listener's answer to the caller.
	reply: Option<api::Reply>,
	/// The control packets that wait to leave.
	output: api::Queue,
	sender: Sender,
	receiver: Receiver,
	counters: api::Counters,
	status: ConnectionStatus,
}

impl Debug for Engine {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Engine")
			.field("settings", &self.settings)
			.field("close_cause", &self.close_cause())
			.finish_non_exhaustive()
	}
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
			reply: opened
				.response
				.map(|response| api::Reply::new(response, settings.remote_sockid)),
			output: api::Queue::new(
				settings.max_recv_payload_size.0 as usize,
				settings.recv_buffer_size.0 as usize,
				TimeBase::new(settings.socket_start_time),
				settings.remote_sockid,
				settings.peer_last_seen.nanos(),
			),
			status: ConnectionStatus::new(settings.send_tsbpd_latency * 2, settings.recv_tsbpd_latency * 2),
			timers: Timers::new(
				settings.peer_last_seen,
				settings.peer_idle_timeout,
				Rtt::initial(settings.rtt),
				duration(api::paced(settings.max_payload_size.0)),
			),
			counters: api::Counters::new(),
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
		let sending = self.sender.buffer.encryption.stream_keys();
		sending.or(self.receiver.decryption.stream_keys())
	}

	/// Panics if the send or receive buffer escapes its own capacity or ordering.
	#[cfg(any(test, feature = "fuzz"))]
	pub(crate) fn assert_bounded(&self) {
		self.sender.buffer.assert_bounded();
		self.receiver.arq.assert_bounded();
	}

	/// How many more packets the receive buffer has room for.
	#[cfg(test)]
	pub(crate) fn receive_buffer_available(&self) -> usize {
		self.receiver.arq.store().available()
	}

	/// The counters so far, with the elapsed time and buffers measured at `now`.
	pub(crate) fn snapshot(&self, now: Instant) -> SocketStatistics {
		let buffer = &self.sender.buffer;
		SocketStatistics {
			elapsed_time: now - self.settings.socket_start_time,
			tx_buffered_time: Duration::from_micros(buffer.duration().into()),
			tx_buffered_data: buffer.len() as u64,
			tx_buffered_bytes: buffer.len_bytes(),
			rx_acknowledged_time: self.receiver.arq.rx_acknowledged_time(),
			..SocketStatistics::counted(self.counters.snapshot())
		}
	}

	/// Append a single UDP payload that fits the current segment. Return
	/// the repair bytes charged to this batch, or None to end it.
	pub(super) fn transmit(&mut self, now: Instant, budget: u64, room: usize, buf: &mut Vec<u8>) -> Option<u64> {
		if let api::Hear::Silent = self.status.hear(now, &self.timers) {
			self.on_silence(now);
		}
		if let Some(response) = self.reply.as_mut().and_then(api::Reply::take) {
			self.output.push(now.nanos(), response, true);
		}
		if self.status.sending() {
			self.expire(now);
			self.sender.buffer.set_repair_budget(budget);
			self.timers.snd.advance(now.nanos(), self.sender.buffer.ready());
		}
		let sent = self.write_packet(now, room, buf);
		self.timers.snd.trim(self.sender.buffer.ready());
		sent
	}

	/// What leaves next. `idle` says that the sender has nothing for now.
	fn leave(&self, now: Instant, idle: bool) -> api::Leave {
		self.status.leave(now, &self.timers, &self.output, idle)
	}

	fn write_packet(&mut self, now: Instant, room: usize, buf: &mut Vec<u8>) -> Option<u64> {
		let mut next = self.leave(now, false);
		if let api::Leave::Media = next {
			match self.sender.buffer.transmit(now, self.status.sender_deadline(), room) {
				Action::Leave => return None,
				Action::Idle => {}
				Action::Close => self.abort(now, api::Cause::Protocol),
				Action::Announce(km) => {
					self.queue(now, ControlTypes::Srt(SrtControlPacket::KeyRefreshRequest(km)));
				}
				Action::Data(data, keys) => {
					keys.serialize(data, buf);
					self.timers.snd.sent();
					self.output.sent(now.nanos());
					let encrypted = data.encryption != DataEncryption::None;
					self.counters
						.sent_data(data.wire_size() as u64, data.retransmitted, encrypted);
					tracing::debug!(socket_id = ?self.settings.local_sockid, ?data, "send");
					return Some(if data.retransmitted {
						data.payload.len() as u64
					} else {
						0
					});
				}
			}
			next = self.leave(now, true);
		}
		if let api::Leave::KeepAlive = next {
			self.queue(now, ControlTypes::KeepAlive);
		}
		let (packet, bytes) = self.output.pop(now.nanos(), room)?;
		buf.extend(bytes);
		self.counters.sent_control(&packet);
		if let (ControlTypes::Handshake(_), Some(reply)) = (&packet.control_type, &mut self.reply) {
			reply.left(now.nanos());
		}
		self.debug(now, "send", &Redacted(&packet));
		Some(0)
	}

	fn queue(&mut self, now: Instant, control: ControlTypes) {
		self.output.push(now.nanos(), control, false);
	}

	#[cfg(test)]
	fn next_packet(&mut self, now: Instant) -> Option<Packet> {
		let mut buf = Vec::new();
		self.transmit(now, u64::MAX, super::MAX_TRANSMIT, &mut buf)?;
		Some(Packet::parse(&mut &buf[..], false).unwrap())
	}

	/// Whether packets wait to be sent.
	pub(crate) fn has_output(&self) -> bool {
		self.output.len() > 0 || self.is_unanswered()
	}

	/// Whether the caller has yet to be sent its response.
	fn is_unanswered(&self) -> bool {
		self.reply.as_ref().is_some_and(api::Reply::is_unsent)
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
			self.count_drops();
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
		// An ACK means delivery, but libsrt discards media still awaiting playout on SHUTDOWN.
		let latency = self.settings.send_tsbpd_latency.as_nanos();
		let played = self.sender.media.played(latency, self.sender.buffer.rtt())?;
		Some(Instant::from_nanos(played))
	}

	/// When the connection next needs a turn: the earliest deadline it schedules, each from the
	/// state that arms it, so a quiet connection sleeps until something is due. A message that was
	/// already due when the driver last asked for one waits for the driver's room, so it doesn't
	/// wake it: `offered` is when that was.
	pub(crate) fn next_timer(&self, now: Instant, offered: Option<Instant>) -> Instant {
		let sending = self.status.sending();
		let needs = api::Needs {
			send: sending
				.then(|| {
					self.sender
						.buffer
						.wake(&self.timers.snd, now, self.status.sender_deadline())
				})
				.flatten()
				.map(Instant::nanos),
			message: self
				.next_release()
				.filter(|&release| Some(release) > offered)
				.map(Instant::nanos),
			lost: self.receiver.arq.store().has_loss(),
			unacked: self.receiver.arq.has_unacked(),
			waits: self.waits(),
		};
		self.status.sleep(now, &self.timers, &self.output, needs)
	}

	/// What closing waits for.
	fn waits(&self) -> api::Waits {
		let quiet = self.output.len() == 0;
		api::Waits {
			playout: self.sender_playout().map(Instant::nanos),
			flushed: self.sender.buffer.is_flushed() && quiet,
			drained: self.receiver.arq.store().is_drained(),
			quiet,
		}
	}

	/// Run the timers due at `now`.
	pub(crate) fn run_timers(&mut self, now: Instant) {
		let mut turn = self.begin(now);
		if let api::Begin::Silent = turn {
			self.on_silence(now);
			turn = self.begin(now);
		}
		let (full_ack, nak) = match turn {
			api::Begin::Over | api::Begin::Silent => return,
			api::Begin::Draining(drained) => return self.on_drained(drained),
			api::Begin::Report(full_ack, nak) => (full_ack, nak),
		};
		if full_ack && let Some(ack) = self.receiver.arq.on_full_ack_event(now) {
			self.queue(now, ControlTypes::Ack(ack));
		}
		if nak && let Some(losses) = self.receiver.arq.on_nak_event(now) {
			self.queue(now, ControlTypes::Nak(losses));
		}
		self.expire(now);
		let (ready, waits) = (self.sender.buffer.ready(), self.waits());
		let (drained, shutdown) = self.status.end(now, &mut self.timers.snd, ready, waits);
		self.on_drained(drained);
		if shutdown {
			self.queue(now, ControlTypes::Shutdown);
		}
	}

	fn begin(&mut self, now: Instant) -> api::Begin {
		self.status
			.begin(now, &mut self.timers, self.receiver.arq.store().is_drained())
	}

	/// A receiver out of time to drain loses the rest.
	fn on_drained(&mut self, drained: api::Drained) {
		let socket_id = self.settings.local_sockid;
		match drained {
			api::Drained::Waiting => {}
			api::Drained::Empty => tracing::info!(?socket_id, "receiver closed and flushed, connection is closed"),
			api::Drained::Late(late) => {
				let late = duration(late);
				tracing::info!(?socket_id, ?late, "receiver timed out flushing, connection is closed");
				self.receiver.arq.clear();
			}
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
		let counters = &mut self.counters;
		let dropped = |bytes| counters.dropped(1, bytes);
		if let Some(period) = self.sender.push(now, at, media.1, dropped) {
			self.timers.snd.set_period(period);
		}
	}

	/// Drops what is too late to send, whatever the pacing. SRT §3.2.9 sends the drop request only if a
	/// later NAK asks for these packets.
	fn expire(&mut self, now: Instant) {
		if let Some((range, bytes)) = self.sender.buffer.drop_too_late_packets(now) {
			self.counters.dropped((range.end - range.start).into(), bytes);
		}
	}

	fn count_drops(&mut self) {
		self.counters.drops(self.receiver.arq.store().drops());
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
		self.status.takes_input()
	}

	/// Take a datagram `from` sent. A malformed one is counted, and one arriving after the idle
	/// deadline cannot revive the peer.
	pub(crate) fn handle(&mut self, now: Instant, packet: Result<Packet, PacketParseError>, from: SocketAddr) {
		match self.status.hear(now, &self.timers) {
			api::Hear::Ignore => return,
			api::Hear::Silent => return self.on_silence(now),
			api::Hear::Take => {}
		}
		self.debug(now, "packet", &packet);
		match packet {
			Ok(packet) => self.handle_packet(now, packet, from),
			Err(error) => {
				self.counters.malformed();
				self.debug(now, "malformed packet", &error);
			}
		}
	}

	/// Close at once for `cause`, telling the peer unless the network is already gone. Does nothing
	/// once closed.
	///
	/// A caller whose response has yet to leave is refused instead: a SHUTDOWN means nothing to it
	/// before that, and after it, it would think it connected.
	pub(crate) fn abort(&mut self, now: Instant, cause: api::Cause) {
		match self.status.abort(self.is_unanswered(), cause) {
			api::Bye::Nothing | api::Bye::Silent => {}
			api::Bye::Refuse => {
				let reason = CoreRejectReason::Close.into();
				if let Some(refusal) = self.reply.as_mut().and_then(|reply| reply.refuse(reason)) {
					self.output.clear();
					self.queue(now, refusal);
				}
			}
			api::Bye::Shutdown => self.shutdown(now),
		}
	}

	/// Tells the peer, in place of whatever waits to leave.
	fn shutdown(&mut self, now: Instant) {
		self.output.clear();
		self.queue(now, ControlTypes::Shutdown);
	}

	/// Stop network traffic without another packet, dropping any queued, and let the receiver
	/// drain what arrived.
	pub(crate) fn disconnect(&mut self, now: Instant) {
		self.output.clear();
		self.reply = None;
		if self.takes_input() {
			self.on_peer_gone();
			self.status.disconnect(now);
		}
	}

	/// The peer fell silent: stop network traffic, while the receiver drains what arrived.
	fn on_silence(&mut self, now: Instant) {
		self.shutdown(now);
		self.on_peer_gone();
	}

	/// The peer's losses can never be filled.
	fn on_peer_gone(&mut self) {
		self.receiver.arq.finish();
		self.count_drops();
	}

	fn handle_packet(&mut self, now: Instant, packet: Packet, from: SocketAddr) {
		let repeats = match (&packet, &self.reply) {
			(Packet::Control(control), Some(reply)) => reply.repeats(control),
			_ => false,
		};
		let route = api::route(
			from == self.settings.remote,
			repeats,
			self.settings.local_sockid.0,
			packet.dest_sockid().0,
			matches!(packet, Packet::Data(_)),
			self.encrypted != Some(MediaDirection::Send),
		);
		match route {
			api::Route::Stranger => return self.unsolicited(now, "invalid address", &(packet, from)),
			api::Route::WrongSocket => return self.unsolicited(now, "invalid socket id", &(packet, from)),
			api::Route::Repeat | api::Route::Breach | api::Route::Take => {}
		}
		self.timers.peer_idle.reset(now.nanos());
		self.sender.buffer.peer_received();
		if let api::Route::Repeat = route {
			return self.repeat_response(now);
		}

		self.counters.arrived(packet.wire_size() as u64);
		match packet {
			Packet::Data(_) if matches!(route, api::Route::Breach) => self.abort(now, api::Cause::Protocol),
			Packet::Data(data) => self.handle_data(now, data),
			Packet::Control(control) => self.handle_control_packet(now, *control),
		}
	}

	fn handle_data(&mut self, now: Instant, data: DataPacket) {
		let (bytes, again) = (data.wire_size() as u64, data.retransmitted);
		let (fate, decrypted, answer) = self.receiver.handle_data(now, data);
		self.counters.data(bytes, again, decrypted, fate);
		// Resynchronizing past an unannounced gap counts it as dropped.
		self.count_drops();
		if let Some(answer) = answer {
			self.queue(now, answer);
		}
	}

	fn handle_control_packet(&mut self, now: Instant, control: ControlPacket) {
		use ControlTypes::*;
		match control.control_type {
			Ack(ack) => self.handle_ack(now, &ack),
			Nak(nak) => self.handle_nak(now, nak),
			DropRequest { first, last, .. } => {
				self.receiver.arq.handle_drop_request(first..last + 1);
				self.count_drops();
			}
			Handshake(_) => self.repeat_response(now),
			Ack2(number) => {
				let rtt = self.receiver.arq.handle_ack2_packet(now, number);
				self.counters.ack2(rtt.map(|rtt| rtt.mean));
				if let Some(rtt) = rtt {
					self.timers.update_rtt(rtt);
					self.sample_drift(now, control.timestamp);
				}
			}
			Shutdown => self.status.handle_shutdown_packet(now, self.settings.local_sockid),
			// This keeps the connection alive, and our idea of the peer's clock current.
			KeepAlive => self.sample_drift(now, control.timestamp),
			// libsrt sends a delay warning only to its file congestion controller, and a peer
			// error only when a file transfer fails, so live mode has nothing to do for either.
			CongestionWarning | PeerError(_) => self.unsolicited(now, "ignored control", &Redacted(&control)),
			Srt(SrtControlPacket::KeyRefreshRequest(keys)) => {
				// Keys that fail to unwrap go unacknowledged, so the peer keeps announcing them.
				if self.encrypted != Some(MediaDirection::Send)
					&& let Ok(response) = self.receiver.decryption.refresh_key_material(keys)
				{
					self.queue(now, Srt(SrtControlPacket::KeyRefreshResponse(response)));
				}
			}
			Srt(SrtControlPacket::KeyRefreshResponse(keys)) => {
				// Any response but the one awaited is the peer's own business, and changes nothing.
				let _ = self.sender.buffer.encryption.handle_key_refresh_response(keys);
			}
			Srt(_) => self.unsolicited(now, "unexpected SRT control", &Redacted(&control)),
		}
	}

	fn handle_ack(&mut self, now: Instant, ack: &Acknowledgement) {
		self.counters.ack(matches!(ack, Acknowledgement::Lite(_)));
		let (number, statistics) = (ack.full_ack_seq_number(), ack.statistics());
		let buffer = &mut self.sender.buffer;
		let rtt = statistics.map(|statistics| statistics.rtt);
		if buffer
			.update_largest_acked_seq_number(ack.ack_number(), number, rtt)
			.is_err()
		{
			return;
		}
		if let Some(statistics) = statistics {
			self.counters.rtt(buffer.rtt().mean);
			buffer.apply_credit(statistics.buffer_available);
		}
		self.timers.snd.trim(buffer.ready());
		if let Some(number) = number {
			self.queue(now, ControlTypes::Ack2(number));
		}
	}

	fn handle_nak(&mut self, now: Instant, nak: CompressedLossList) {
		self.counters.nak();
		// add_to_loss_list merges adjacent or overlapping pieces. Keep
		// disjoint ones separate: a peer may still hold media between them.
		let mut slots = self.output.drop_slots(nak.0.len());
		for (loss, range) in self.sender.buffer.add_to_loss_list(nak) {
			match loss {
				Loss::Added => self.counters.requested((range.end - range.start).into()),
				Loss::Dropped if slots > 0 => {
					slots -= 1;
					let request = ControlTypes::DropRequest {
						msg_to_drop: MsgNumber(0),
						first: range.start,
						last: range.end - 1,
					};
					self.output.push(now.nanos(), request, false);
				}
				Loss::Ignored | Loss::Dropped => {}
			}
		}
	}

	/// Follow the drift of the peer's clock, which stamped a packet arriving at `now` with `ts`.
	///
	/// As in libsrt, only an ACK2 that answers our ACK and a keepalive are samples: both are stamped as
	/// they leave. The handshake set the clock, and a late copy of one, or an induction's answer that
	/// echoes our own timestamp, says nothing of it.
	fn sample_drift(&mut self, now: Instant, ts: TimeStamp) {
		if self.receiver.arq.sample_drift(now, ts) {
			self.counters.adjusted();
		}
	}

	/// A listener repeats its response to a peer's handshake on an open connection.
	fn repeat_response(&mut self, now: Instant) {
		if let Some(response) = self.reply.as_mut().and_then(|reply| reply.again(now.nanos())) {
			self.queue(now, response);
		}
	}

	fn debug(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::debug!(
			elapsed = ?(now - self.settings.socket_start_time),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	fn info(&self, now: Instant, tag: &str, detail: &impl Debug) {
		tracing::info!(
			elapsed = ?(now - self.settings.socket_start_time),
			socket_id = ?self.settings.local_sockid,
			peer = %self.settings.remote,
			reason = tag,
			"{detail:?}"
		);
	}

	/// Count and ignore a packet the peer, or anyone spoofing it, had no business sending; at
	/// debug, since a sprayer would otherwise fill the log.
	fn unsolicited(&mut self, now: Instant, tag: &str, detail: &impl Debug) {
		self.counters.unsolicited();
		self.debug(now, tag, detail);
	}
}

#[cfg(test)]
mod model;
#[cfg(test)]
mod test;
