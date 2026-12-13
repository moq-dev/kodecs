mod status;
pub(crate) use status::*;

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

#[derive(Debug, Eq, PartialEq)]
pub struct Connection {
	pub settings: ConnectionSettings,
	/// The keys, if the connection is encrypted, which only its media direction gets.
	pub(crate) cipher: Option<CipherSettings>,
	pub(crate) handshake: Handshake,
}

#[derive(Debug, Eq, PartialEq, Clone)]
pub struct ConnectionSettings {
	/// The remote socket to send & receive to
	pub remote: SocketAddr,

	/// The socket id of the UDT entity on the other side
	pub(crate) remote_sockid: SocketId,

	/// The local UDT socket id
	pub(crate) local_sockid: SocketId,

	/// The time that this socket started at, used to develop timestamps
	/// This is precisely the time that the Initiator sends the first packet (or an approximation if not the initiator, assuming symmetrical latency)
	pub(crate) socket_start_time: Instant,

	/// the initial RTT, to be used with TSBPD
	pub rtt: Duration,

	/// The first sequence number that will be sent/received
	pub(crate) init_seq_num: SeqNumber,

	/// The largest payload a data packet carries, which splits larger messages
	pub max_payload_size: PacketSize,

	/// The largest payload the peer may send: the negotiated MSS less the headers. A larger
	/// data packet is refused before it is decrypted or buffered.
	pub(crate) max_recv_payload_size: PacketSize,

	/// The maximum flow size
	pub(crate) max_flow_size: PacketCount,

	/// The TSBPD of the connection--the max of each side's respective latencies
	pub send_tsbpd_latency: Duration,
	pub recv_tsbpd_latency: Duration,

	/// The Too-Late Packet Drop (TLPKTDROP) mechanism allows the sender to
	/// drop packets that have no chance to be delivered in time, and allows
	/// the receiver to skip missing packets that have not been delivered in time
	pub too_late_packet_drop: bool,
	/// Whether the peer can skip late data we send.
	pub peer_too_late_packet_drop: bool,
	/// Last peer activity during connection establishment.
	pub(crate) peer_last_seen: Instant,

	pub peer_idle_timeout: Duration,

	/// Size of the receive buffer, in packets
	pub recv_buffer_size: PacketCount,
	/// Size of the send buffer, in packets
	pub send_buffer_size: PacketCount,
	pub stream_id: Option<String>,
	pub(crate) bandwidth: LiveBandwidthMode,
	pub(crate) statistics_interval: Duration,
}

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

#[derive(Clone, Eq, PartialEq)]
pub enum Action<'a> {
	ReleaseData((Instant, Bytes)),
	SendPacket((Packet, SocketAddr)),
	UpdateStatistics(&'a SocketStatistics),
	WaitForData(Duration),
	Close,
}

pub enum Input {
	Data(Option<(Instant, Bytes)>),
	Packet(ReceivePacketResult),
	DataReleased,
	PacketSent,
	StatisticsUpdated,
	Timer,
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

	pub fn is_open(&self) -> bool {
		self.status.is_open()
	}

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

	pub fn update_statistics(&mut self, now: Instant) {
		self.stats.elapsed_time = now - self.settings.socket_start_time;
		self.stats.tx_buffered_time = self.sender.tx_buffered_time();
		self.stats.tx_buffered_data = self.sender.tx_buffered_packets();
		self.stats.tx_buffered_bytes = self.sender.tx_buffered_bytes();

		self.stats.rx_acknowledged_time = self.receiver.rx_acknowledged_time();
	}

	pub fn next_packet(&mut self, now: Instant) -> Option<(Packet, SocketAddr)> {
		let p = self.output.pop_packet()?;
		self.stats.tx_all_packets += 1;
		self.stats.tx_all_bytes += u64::try_from(p.wire_size()).unwrap();

		// payload length + (20 bytes IPv4 + 8 bytes UDP + 16 bytes SRT)
		match &p {
			Packet::Data(d) => {
				self.stats.tx_data += 1;
				self.stats.tx_bytes += u64::try_from(d.wire_size()).unwrap();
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
		Some((p, self.settings.remote))
	}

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
					self.warn(now, "output", &error);
				}
				_ => return None,
			}
		}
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
			Some(self.output.next_keepalive()),
			self.receiver.has_loss().then(|| self.timers.next_nak()),
			(self.receiver.arq.unacked_packet_count() > 0).then(|| self.timers.next_full_ack()),
			self.timers.next_snd(busy),
			// A due timeout makes the sender busy, so pacing then decides when it goes out.
			(!busy).then(|| self.sender.next_rto()).flatten(),
			next_message,
			self.status.next_check(
				now,
				self.sender.is_flushed(),
				self.receiver.is_drained(),
				self.receiver.is_flushed(),
				self.output.is_empty(),
			),
		];
		deadlines
			.into_iter()
			.flatten()
			.min()
			.map_or(now, |deadline| deadline.max(now))
	}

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

	pub fn statistics(&self) -> &SocketStatistics {
		&self.stats
	}

	/// Run the timers due at `now` and return [`next_timer`](Self::next_timer) for a driver with
	/// room for released data; one without room asks `next_timer(now, false)` instead.
	pub fn check_timers(&mut self, now: Instant) -> Instant {
		if !self.is_open() {
			return now;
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
			return self.next_timer(now, true);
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
			self.sender().on_snd_event(now, elapsed_periods);
			if !self.is_open() {
				return now;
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
			self.sender.is_flushed(),
			self.receiver.is_flushed(),
			self.output.is_empty(),
		) {
			self.output.send_control(now, ControlTypes::Shutdown);
		}

		self.output.ensure_alive(now);

		self.next_timer(now, true)
	}

	pub fn handle_data_input(&mut self, now: Instant, data: Option<(Instant, Bytes)>) {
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

	pub fn handle_packet_input(&mut self, now: Instant, packet: ReceivePacketResult) {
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

	fn abort(&mut self, now: Instant) {
		self.output.shutdown(now);
		self.status.close();
	}

	pub fn on_peer_idle_timeout(&mut self, now: Instant) {
		self.output.shutdown(now);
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
			&& let Handshake::Listener(ControlTypes::Handshake(response)) = &self.handshake
			&& request.shake_type == ShakeType::Conclusion
			&& request.socket_id == self.settings.remote_sockid
			&& request.init_seq_num == self.settings.init_seq_num
			&& request.syn_cookie == response.syn_cookie
		{
			self.timers.peer_received(now);
			self.output.send_control(now, ControlTypes::Handshake(response.clone()));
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
			Packet::Data(data) => {
				if self.receiver().handle_data_packet(now, data).is_err() {
					self.abort(now);
				}
			}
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
		if let Handshake::Listener(control) = &self.handshake {
			self.output.send_control(now, control.clone());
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
mod duplex_connection {
	use assert_matches::assert_matches;

	use Action::*;
	use ControlTypes::*;
	use Packet::*;

	use crate::protocol::time::Rtt;

	use super::*;

	const MILLIS: Duration = Duration::from_millis(1);
	const SND: Duration = MILLIS;
	const TSBPD: Duration = Duration::from_secs(1);

	fn remote_addr() -> SocketAddr {
		([127, 0, 0, 1], 2223).into()
	}

	fn remote_sockid() -> SocketId {
		SocketId(2)
	}

	fn local_sockid() -> SocketId {
		SocketId(2)
	}

	fn new_connection(now: Instant) -> Connection {
		Connection {
			settings: ConnectionSettings {
				remote: remote_addr(),
				remote_sockid: remote_sockid(),
				local_sockid: local_sockid(),
				peer_last_seen: now,
				peer_too_late_packet_drop: true,
				socket_start_time: now,
				rtt: Duration::default(),
				init_seq_num: SeqNumber::new_truncate(0),
				max_payload_size: PacketSize(1316),
				max_recv_payload_size: PacketSize(1456),
				max_flow_size: PacketCount(8192),
				send_tsbpd_latency: TSBPD,
				recv_tsbpd_latency: TSBPD,
				recv_buffer_size: PacketCount(1024),
				send_buffer_size: PacketCount(1024),
				stream_id: None,
				bandwidth: LiveBandwidthMode::Unlimited,
				statistics_interval: Duration::from_secs(10),
				peer_idle_timeout: Duration::from_secs(5),
				too_late_packet_drop: true,
			},
			cipher: None,
			handshake: crate::protocol::handshake::Handshake::Connector,
		}
	}

	fn media(seq: SeqNumber, payload: &'static [u8]) -> (Packet, SocketAddr) {
		(
			Data(DataPacket {
				dest_sockid: local_sockid(),
				seq_number: seq,
				message_number: MsgNumber::new_truncate(seq.0),
				message_loc: PacketLocation::ONLY,
				in_order_delivery: false,
				retransmitted: false,
				encryption: DataEncryption::None,
				timestamp: TimeStamp::MIN,
				payload: Bytes::from_static(payload),
			}),
			remote_addr(),
		)
	}

	// libsrt v1.5.6, CUDT::handleSocketPacketReception: bufidx >= capacity
	// rejects an arrival and breaks an empty TSBPD/TLPKTDROP connection.
	#[test]
	fn receive_window_edges() {
		let now = Instant::ZERO;
		let base = SeqNumber(SeqNumber::MAX - 2);
		for occupied in [false, true] {
			for late_drop in [false, true] {
				for offset in [3, 4, 5] {
					let mut config = new_connection(now);
					config.settings.init_seq_num = base;
					config.settings.recv_buffer_size = PacketCount(4);
					config.settings.too_late_packet_drop = late_drop;
					let mut c = DuplexConnection::new(config);
					if occupied {
						c.handle_packet_input(now, Ok(media(base, b"first")));
					}
					let action = c.handle_input(now, Input::Packet(Ok(media(base + offset, b"last"))));
					if offset == 3 {
						assert_matches!(
							action,
							SendPacket((
								Control(ControlPacket {
									control_type: Nak(_),
									..
								}),
								_
							))
						);
						assert_eq!(c.statistics().rx_unique_data, 1 + u64::from(occupied));
					} else if !occupied && late_drop {
						assert_matches!(
							action,
							SendPacket((
								Control(ControlPacket {
									control_type: Shutdown,
									..
								}),
								_
							))
						);
						assert_eq!(c.handle_input(now, Input::PacketSent), Close);
					} else {
						assert_matches!(action, WaitForData(_));
						assert_eq!(
							c.next_data(now.saturating_add(TSBPD)).map(|m| m.1),
							occupied.then(|| Bytes::from_static(b"first"))
						);
					}
					assert_eq!(c.statistics().rx_rejected_data, u64::from(offset >= 4));
					assert_eq!(c.statistics().rx_dropped_data, 0);
				}
			}
		}
	}

	#[test]
	fn gap_feedback_repair_and_timer_only_playout() {
		let start = Instant::ZERO;
		let base = SeqNumber(SeqNumber::MAX - 1);
		for repair in [false, true] {
			let mut config = new_connection(start);
			config.settings.init_seq_num = base;
			config.settings.recv_buffer_size = PacketCount(4);
			let mut c = DuplexConnection::new(config);
			c.handle_packet_input(start, Ok(media(base + 2, b"third")));
			for now in [start, start.saturating_add(TSBPD / 2)] {
				c.check_timers(now);
				let Some((
					Control(ControlPacket {
						control_type: Nak(holes),
						..
					}),
					_,
				)) = c.next_packet(now)
				else {
					panic!("expected in-window loss feedback");
				};
				assert_eq!(holes.iter_ranges().collect::<Vec<_>>(), [(base, base + 1)]);
			}
			let now = start.saturating_add(TSBPD / 2);
			if repair {
				c.handle_packet_input(now, Ok(media(base + 1, b"second")));
				c.handle_packet_input(now, Ok(media(base, b"first")));
			} else {
				// The same loss is explicitly abandoned twice, then crossed by playout.
				let request = Control(ControlPacket {
					dest_sockid: local_sockid(),
					timestamp: TimeStamp::MIN + TSBPD / 2,
					control_type: ControlTypes::new_drop_request(MsgNumber(0), base + 1..base + 2),
				});
				for _ in 0..2 {
					c.handle_packet_input(now, Ok((request.clone(), remote_addr())));
				}
				assert_eq!(c.statistics().rx_dropped_data, 1);
			}
			let release = start.saturating_add(TSBPD + Duration::from_millis(5));
			c.check_timers(release);
			if repair {
				assert_eq!(c.next_data(release).unwrap().1, &b"first"[..]);
				assert_eq!(c.next_data(release).unwrap().1, &b"second"[..]);
			}
			assert_eq!(c.next_data(release).unwrap().1, &b"third"[..]);
			c.handle_packet_input(release, Ok(media(base, b"late copy")));
			assert_eq!(c.statistics().rx_belated_data, 1);
			assert_eq!(c.statistics().rx_dropped_data, if repair { 0 } else { 2 });
		}
	}

	/// A peer's junk is counted and ignored rather than logged above debug.
	#[test]
	fn junk_is_counted() {
		let now = Instant::ZERO;
		let mut c = DuplexConnection::new(new_connection(now));
		let (packet, _) = media(SeqNumber::new_truncate(0), b"elsewhere");
		c.handle_packet_input(now, Ok((packet, ([127, 0, 0, 1], 9999).into())));
		let (mut packet, from) = media(SeqNumber::new_truncate(0), b"another socket");
		if let Data(data) = &mut packet {
			data.dest_sockid = SocketId(7);
		}
		c.handle_packet_input(now, Ok((packet, from)));
		c.handle_packet_input(now, Err(PacketParseError::NotEnoughData.into()));

		assert_eq!(c.statistics().rx_unsolicited, 2);
		assert_eq!(c.statistics().rx_parse_errors, 1);
		assert_eq!(c.statistics().rx_all_packets, 0);
		assert!(c.is_open());
	}

	/// A data packet larger than the negotiated MSS allows is refused before it takes a slot.
	#[test]
	fn an_oversized_payload_is_refused() {
		let now = Instant::ZERO;
		let mut c = DuplexConnection::new(new_connection(now));
		static OVERSIZED: [u8; 1457] = [0; 1457];
		c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED)));
		assert_eq!(c.statistics().rx_rejected_data, 1);
		assert_eq!(c.statistics().rx_unique_data, 0);
		c.handle_packet_input(now, Ok(media(SeqNumber(0), &OVERSIZED[..1456])));
		assert_eq!(c.statistics().rx_unique_data, 1);
	}

	#[test]
	fn idle_ends_network_input_while_local_playout_drains() {
		let now = Instant::ZERO;
		for shutdown in [false, true] {
			let mut config = new_connection(now);
			let latency = Duration::from_secs(8);
			config.settings.recv_tsbpd_latency = latency;
			let idle = now.saturating_add(config.settings.peer_idle_timeout);
			let mut c = DuplexConnection::new(config);
			c.handle_packet_input(now, Ok(media(SeqNumber(0), b"final")));
			if shutdown {
				c.handle_packet_input(
					now,
					Ok((
						Control(ControlPacket {
							timestamp: TimeStamp::MIN,
							dest_sockid: local_sockid(),
							control_type: Shutdown,
						}),
						remote_addr(),
					)),
				);
			}
			c.check_timers(idle);
			c.handle_packet_input(idle, Ok(media(SeqNumber(1), b"expired")));
			assert_eq!(c.statistics().rx_unique_data, 1);
			let release = now.saturating_add(latency);
			assert_eq!(c.next_timer(idle, true), release);
			assert!(c.next_data(idle).is_none());
			assert_eq!(c.next_data(release).unwrap().1, &b"final"[..]);
			assert!(c.should_close(release));
		}
	}

	#[test]
	fn input_data_close() {
		let start = Instant::ZERO;
		let mut config = new_connection(start);
		config.settings.init_seq_num = SeqNumber(2);
		let mut connection = DuplexConnection::new(config);

		let mut now = start;
		assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
		assert_eq!(
			connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
			WaitForData(SND)
		);
		assert_eq!(
			connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
			WaitForData(SND)
		);

		assert_eq!(
			connection.handle_input(now, Input::Data(None)),
			WaitForData(SND),
			"input data 'close' should drain the send buffers"
		);

		now = now.saturating_add(SND);
		assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));
		assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
		now = now.saturating_add(SND);
		assert_matches!(connection.handle_input(now, Input::Timer), SendPacket((Data(_), _)));

		// acknowledge first packet
		let packet = Control(ControlPacket {
			timestamp: TimeStamp::MIN,
			dest_sockid: SocketId(2),
			control_type: Ack(Acknowledgement::Full(
				SeqNumber(3),
				AckStatistics {
					rtt: Rtt::new(TimeSpan::ZERO, TimeSpan::ZERO).unwrap(),
					buffer_available: 10000,
					packet_receive_rate: None,
					estimated_link_capacity: None,
					data_receive_rate: None,
				},
				FullAckSeqNumber::INITIAL,
			)),
		});
		assert_eq!(
			connection.handle_input(now, Input::Packet(Ok((packet, remote_addr())))),
			SendPacket((
				Control(ControlPacket {
					timestamp: TimeStamp::from_micros(2_000),
					dest_sockid: SocketId(2),
					control_type: Ack2(FullAckSeqNumber::INITIAL),
				}),
				remote_addr()
			))
		);

		// if the last packet was not acknowledged wait for drain timeout to actually close
		//  which can include sending keep alive messages too
		now = now.saturating_add(Duration::from_secs(4));
		assert_matches!(
			connection.handle_input(now, Input::Timer),
			SendPacket((
				Control(ControlPacket {
					control_type: Shutdown,
					..
				}),
				_
			))
		);
		assert_eq!(connection.handle_input(now, Input::Timer), Close);
	}

	/// A driver with no room for released data isn't woken by a message waiting for that room.
	#[test]
	fn a_full_driver_sleeps_through_a_waiting_message() {
		let start = Instant::ZERO;
		let mut sender = DuplexConnection::new(new_connection(start));
		let mut receiver = DuplexConnection::new(new_connection(start));

		sender.handle_input(start, Input::Data(Some((start, Bytes::from_static(b"payload")))));
		let now = start.saturating_add(SND);
		let SendPacket(packet) = sender.handle_input(now, Input::Timer) else {
			panic!("the payload goes out once the send period passes");
		};
		receiver.handle_packet_input(now, Ok(packet));

		let now = now.saturating_add(TSBPD * 2);
		receiver.check_timers(now);
		assert_eq!(receiver.next_timer(now, true), now, "the message is due");
		assert!(receiver.next_timer(now, false) > now);
		assert!(receiver.next_data(now).is_some());
	}

	#[test]
	fn too_late_packet_drop() {
		let start = Instant::ZERO;
		let mut connection = DuplexConnection::new(new_connection(start));

		let mut now = start;
		assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));
		assert_eq!(
			connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
			WaitForData(SND)
		);
		// the last packet sent is kept around for retransmit on flush
		// keeping this original behavior intact otherwise integration tests fail
		assert_eq!(
			connection.handle_input(now, Input::Data(Some((start, Bytes::new())))),
			WaitForData(SND)
		);

		now = now.saturating_add(SND);
		assert_matches!(
			connection.handle_input(now, Input::Timer),
			SendPacket((Data(DataPacket { seq_number, retransmitted: false, .. }), _)) if seq_number.0 == 0
		);
		assert_matches!(
			connection.handle_input(now, Input::Timer),
			SendPacket((Data(DataPacket {seq_number, retransmitted: false, ..}), _)) if seq_number.0 == 1
		);

		// Both unacknowledged probe packets are retransmitted, paced a period apart: an idle
		// sender banks no burst.
		now = now.saturating_add(TSBPD);

		assert_matches!(
			connection.handle_input(now, Input::Timer),
			SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 0
		);
		assert_eq!(connection.handle_input(now, Input::Timer), WaitForData(SND));
		now = now.saturating_add(SND);
		assert_matches!(
			connection.handle_input(now, Input::Timer),
			SendPacket((Data(DataPacket {seq_number, retransmitted: true, ..}), _)) if seq_number.0 == 1
		);

		assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

		now = now.saturating_add(TSBPD / 4); // TSBPD * 1.25
		assert_matches!(connection.handle_input(now, Input::Timer), WaitForData(_));

		// https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-00#section-3.2.9
		//
		// 3.2.9.  Message Drop Request
		//
		//    A Message Drop Request control packet is sent by the sender to the
		//    receiver when it requests the retransmission of an unacknowledged
		//    packet (all or part of a message) which is not present in the
		//    sender's buffer.  This may happen, for example, when a TTL parameter
		//    (passed in the sending function) triggers a timeout for
		//    retransmitting lost packets which constitute parts of a message,
		//    causing these packets to be removed from the sender's buffer.
		//
		//    The sender notifies the receiver that it must not wait for
		//    retransmission of this message.  Note that a Message Drop Request
		//    control packet is not sent if the Too Late Packet Drop mechanism
		//    (Section 4.6) causes the sender to drop a message, as in this case
		//    the receiver is expected to drop it anyway.
		assert_eq!(
			connection.handle_input(
				now,
				Input::Packet(Ok((
					Control(ControlPacket {
						timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
						dest_sockid: remote_sockid(),
						control_type: Nak((SeqNumber(0)..SeqNumber(2)).into()),
					}),
					remote_addr()
				)))
			),
			SendPacket((
				Control(ControlPacket {
					timestamp: TimeStamp::MIN + 2 * SND + TSBPD + TSBPD / 4,
					dest_sockid: remote_sockid(),
					control_type: DropRequest {
						msg_to_drop: MsgNumber(0),
						range: SeqNumber(0)..=SeqNumber(1)
					}
				}),
				remote_addr()
			))
		);
	}
}
