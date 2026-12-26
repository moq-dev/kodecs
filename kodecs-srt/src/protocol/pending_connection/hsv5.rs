//! Defines the HSV5 "state machine"

use std::{
	cmp::{max, min},
	net::SocketAddr,
	time::Duration,
};

use crate::Instant;

use crate::{
	access::RejectReason, connection::ConnectionSettings, options::*, packet::*, protocol::time::TimeBase, rng::Rng,
	settings::*,
};

use super::ConnectError;

/// The smallest packet size a peer may negotiate, libsrt's smallest `SRTO_MSS`. Below it a
/// message would split into a packet per byte, or never finish splitting at zero.
pub(crate) const MIN_PACKET_SIZE: PacketSize = PacketSize(76);

/// The IPv4, UDP, and SRT header bytes libsrt takes out of the MSS to size a payload.
const PACKET_OVERHEAD: u64 = 20 + 8 + 16;

/// The MSS both sides can send: the smaller of `settings`' and the peer's `mss`.
pub(crate) fn segment_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	min(settings.max_segment_size, mss)
}

/// The largest payload the segment both sides can send leaves room for.
fn segment_payload_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	PacketSize(segment_size(settings, mss).0.saturating_sub(PACKET_OVERHEAD))
}

/// The largest payload this side sends to a peer advertising `mss`: what our own setting
/// allows, within the segment both sides can send.
fn payload_size(settings: &ConnInitSettings, mss: PacketSize) -> PacketSize {
	let available = segment_payload_size(settings, mss);
	match settings.max_payload_size {
		PacketSize(0) => available,
		limit => min(limit, available),
	}
}

/// A latency as the handshake carries it, in whole milliseconds, so both sides run with the
/// latency the wire says.
fn wire_latency(latency: Duration) -> Duration {
	Duration::from_millis(latency.as_millis() as u64)
}

fn handshake_flags(settings: &ConnInitSettings) -> SrtShakeFlags {
	let mut flags = SrtShakeFlags::SUPPORTED;
	if let Some(keys) = &settings.encryption {
		flags.remove(match keys.direction {
			MediaDirection::Send => SrtShakeFlags::TSBPDRCV,
			MediaDirection::Receive => SrtShakeFlags::TSBPDSND,
		});
	}
	// Only a side that receives drops too-late packets.
	flags.set(SrtShakeFlags::TLPKTDROP, flags.contains(SrtShakeFlags::TSBPDRCV));
	flags
}

/// A duplex-capable libsrt peer can serve either application-agreed live direction.
fn supports_direction(settings: &Encryption, peer: SrtShakeFlags) -> bool {
	peer.contains(match settings.direction {
		MediaDirection::Send => SrtShakeFlags::TSBPDRCV,
		MediaDirection::Receive => SrtShakeFlags::TSBPDSND,
	})
}

/// What the listener answers an accepted caller with, and the connection it opens.
type Accepted = (HandshakeVsInfo, ConnectionSettings, Option<CipherSettings>);

#[expect(clippy::too_many_arguments, reason = "the handshake's parts, once per connection")]
pub(super) fn gen_access_control_response(
	now: Instant,
	timestamp: TimeStamp,
	settings: &mut ConnInitSettings,
	local_sockid: SocketId,
	rng: &mut Rng,
	from: SocketAddr,
	with_hsv5: HandshakeControlInfo,
	incoming: HsV5Info,
	encryption: Option<Encryption>,
) -> Result<Accepted, RejectReason> {
	settings.encryption = encryption;

	if segment_size(settings, with_hsv5.max_segment_size) < MIN_PACKET_SIZE
		|| settings.max_flow_size.min(with_hsv5.max_flow_size).0 == 0
	{
		return Err(CoreRejectReason::Rogue.into());
	}

	// An answer, however late, ends the handshake one way or the other, so a caller that left
	// out its request is refused as libsrt refuses it.
	let Some(SrtControlPacket::HandshakeRequest(hs)) = incoming.ext_hs else {
		return Err(CoreRejectReason::Rogue.into());
	};

	// The listener checks its minimum against the keys in the request. The advertised
	// size in the handshake header need not match them.
	let (cipher, ext_km) = match (&settings.encryption, &incoming.ext_km) {
		(None, None) => (None, None),
		(Some(ks), Some(SrtControlPacket::KeyRefreshRequest(km))) => {
			if !supports_direction(ks, hs.flags) {
				return Err(ServerRejectReason::BadMode.into());
			}
			match CipherSettings::new(ks, &settings.key_refresh, km, rng) {
				// libsrt's response echoes the request.
				Ok(cipher) => (Some(cipher), Some(SrtControlPacket::KeyRefreshResponse(km.clone()))),
				Err(KeyMaterialError::KeyTooShort) => {
					return Err(CoreRejectReason::Unsecure.into());
				}
				Err(_) => {
					return Err(CoreRejectReason::BadSecret.into());
				}
			}
		}
		// No keys for a passphrase, keys without one, or a response in place of a request.
		_ => return Err(CoreRejectReason::Unsecure.into()),
	};

	let sid = if let HandshakeVsInfo::V5(info) = &with_hsv5.info {
		info.sid.clone()
	} else {
		None
	};

	// Stateless inductions yield no RTT sample. Use libsrt's initial estimate.
	const INITIAL_RTT: Duration = Duration::from_millis(100);
	let send_latency = max(wire_latency(settings.send_latency), hs.recv_latency);
	let recv_latency = max(wire_latency(settings.recv_latency), hs.send_latency);

	Ok((
		HandshakeVsInfo::V5(HsV5Info {
			key_size: cipher
				.as_ref()
				.map_or(KeySize::Unspecified, |c| c.stream_keys.key_size()),
			ext_hs: Some(SrtControlPacket::HandshakeResponse(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: handshake_flags(settings),
				send_latency,
				recv_latency,
			})),
			ext_km,
			sid,
			unsupported: None,
			oversized_sid: false,
		}),
		ConnectionSettings {
			remote: from,
			rtt: INITIAL_RTT,
			socket_start_time: now.saturating_sub(INITIAL_RTT / 2), // initiate happened 0.5RTT ago
			peer_clock: TimeBase::at(now, timestamp),
			remote_sockid: with_hsv5.socket_id,
			init_seq_num: with_hsv5.init_seq_num,
			max_flow_size: min(settings.max_flow_size, with_hsv5.max_flow_size),
			max_payload_size: payload_size(settings, with_hsv5.max_segment_size),
			max_recv_payload_size: segment_payload_size(settings, with_hsv5.max_segment_size),
			send_tsbpd_latency: send_latency,
			recv_tsbpd_latency: recv_latency,
			local_sockid,
			recv_buffer_size: settings.recv_buffer_size,
			send_buffer_size: settings.send_buffer_size,
			peer_idle_timeout: settings.peer_idle_timeout,
			too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDSND),
			peer_too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDRCV | SrtShakeFlags::TLPKTDROP),
			peer_last_seen: now,
		},
		cipher,
	))
}

#[derive(Debug)]
pub(super) struct StartedInitiator {
	sent_keys: Option<KeyingMaterialMessage>,
	cipher: Option<CipherSettings>,
	settings: ConnInitSettings,
	initiate_time: Instant,
}

pub(super) fn start_hsv5_initiation(
	settings: ConnInitSettings,
	streamid: Option<String>,
	now: Instant,
	cipher: Option<CipherSettings>,
) -> (HandshakeVsInfo, StartedInitiator) {
	// An empty stream id has no SID extension: a zero-length block is malformed on the wire.
	let streamid = streamid.filter(|id| !id.is_empty());
	let sent_keys = cipher.as_ref().and_then(CipherSettings::wrap_keying_material);

	(
		HandshakeVsInfo::V5(HsV5Info {
			key_size: settings
				.encryption
				.as_ref()
				.map_or(KeySize::Unspecified, |ks| ks.key_size),
			ext_hs: Some(SrtControlPacket::HandshakeRequest(SrtHandshake {
				version: SrtVersion::CURRENT,
				flags: handshake_flags(&settings),
				send_latency: wire_latency(settings.send_latency),
				recv_latency: wire_latency(settings.recv_latency),
			})),
			ext_km: sent_keys
				.clone()
				.map(|km| SrtControlPacket::KeyRefreshRequest(Box::new(km))),
			sid: streamid,
			unsupported: None,
			oversized_sid: false,
		}),
		StartedInitiator {
			sent_keys,
			cipher,
			settings,
			initiate_time: now,
		},
	)
}

impl StartedInitiator {
	/// Whether the listener's response keys the connection as this side asked: it echoes the
	/// key material sent, or carries none when none was.
	pub(super) fn accepts_key_material(&self, response: &HandshakeVsInfo) -> bool {
		let ext_km = match response {
			HandshakeVsInfo::V5(hs) => hs.ext_km.as_ref(),
			HandshakeVsInfo::V4(_) => None,
		};
		match (&self.sent_keys, ext_km) {
			(None, None) => true,
			(Some(sent), Some(SrtControlPacket::KeyRefreshResponse(reply))) => sent == reply.as_ref(),
			_ => false,
		}
	}

	#[expect(clippy::result_large_err, reason = "once per handshake")]
	pub(super) fn finish_hsv5_initiation(
		self,
		response: &HandshakeControlInfo,
		from: SocketAddr,
		local_sockid: SocketId,
		now: Instant,
		timestamp: TimeStamp,
	) -> Result<(ConnectionSettings, Option<CipherSettings>), (Self, ConnectError)> {
		let incoming = match &response.info {
			HandshakeVsInfo::V5(hs) => hs,
			i => return Err((self, ConnectError::UnsupportedProtocolVersion(i.version()))),
		};

		let hs = match incoming.ext_hs {
			Some(SrtControlPacket::HandshakeResponse(hs)) => hs,
			Some(_) => return Err((self, ConnectError::ExpectedHsResp)),
			None => return Err((self, ConnectError::ExpectedExtFlags)),
		};

		// validate response
		if self
			.settings
			.encryption
			.as_ref()
			.is_some_and(|keys| !supports_direction(keys, hs.flags))
		{
			return Err((self, ConnectError::IncompatibleMediaDirection));
		}
		let settings = ConnectionSettings {
			remote: from,
			rtt: now - self.initiate_time,
			socket_start_time: self.initiate_time,
			peer_clock: TimeBase::at(now, timestamp),
			init_seq_num: response.init_seq_num,
			remote_sockid: response.socket_id,
			max_flow_size: min(self.settings.max_flow_size, response.max_flow_size),
			max_payload_size: payload_size(&self.settings, response.max_segment_size),
			max_recv_payload_size: segment_payload_size(&self.settings, response.max_segment_size),
			send_tsbpd_latency: max(wire_latency(self.settings.send_latency), hs.recv_latency),
			recv_tsbpd_latency: max(wire_latency(self.settings.recv_latency), hs.send_latency),
			local_sockid,
			recv_buffer_size: self.settings.recv_buffer_size,
			send_buffer_size: self.settings.send_buffer_size,
			peer_idle_timeout: self.settings.peer_idle_timeout,
			too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDSND),
			peer_too_late_packet_drop: hs.flags.contains(SrtShakeFlags::TSBPDRCV | SrtShakeFlags::TLPKTDROP),
			peer_last_seen: now,
		};
		Ok((settings, self.cipher))
	}
}

#[cfg(test)]
mod test;
