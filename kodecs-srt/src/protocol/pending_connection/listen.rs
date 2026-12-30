use std::{fmt, net::SocketAddr, time::Duration};

use crate::{
	Instant,
	access::{CoreRejectReason, RejectReason},
	api::{self, Access, Phase, Step},
	connection::Opened,
	options::{Encryption, KeySize, StreamId},
	packet::*,
	rng::Rng,
	settings::{CipherSettings, ConnInitSettings, KeyMaterialError},
};

use super::ConnectError;

/// A listener's end of one caller's handshake, waiting for its conclusion and then for the
/// application's answer.
pub(crate) struct Listen<S> {
	init_settings: ConnInitSettings,
	local_sockid: SocketId,
	/// Draws the keys this side sends later.
	rng: Rng,
	from: SocketAddr,
	state: S,
}

pub(crate) struct ConclusionWait {
	cookie: i32,
}

pub(crate) struct AccessControlWait {
	timestamp: TimeStamp,
	shake: HandshakeControlInfo,
	arrived: Instant,
}

#[derive(Debug)]
pub(crate) enum ListenPacketOutcome {
	/// The caller waits for an answer, and asks for this stream.
	RequestAccess(Box<Listen<AccessControlWait>>, Option<StreamId>),
	/// It asked for what this crate can't serve. Send it the refusal.
	Reject(Packet),
	NotHandled(#[cfg_attr(not(test), expect(dead_code, reason = "verified by handshake unit tests"))] ConnectError),
}

/// The answer to an induction from `shake`: upgrade it to HSv5 and hand back `cookie`.
pub(crate) fn induction_response(
	settings: &ConnInitSettings,
	local_sockid: SocketId,
	timestamp: TimeStamp,
	shake: HandshakeControlInfo,
	cookie: i32,
) -> Packet {
	api::welcome(settings.terms(local_sockid), timestamp, &shake, cookie).into()
}

fn refusal(
	local_sockid: SocketId,
	caller: &HandshakeControlInfo,
	timestamp: TimeStamp,
	reason: impl Into<i32>,
) -> Packet {
	Packet::from(ControlPacket {
		timestamp,
		dest_sockid: caller.socket_id,
		control_type: ControlTypes::Handshake(api::refuse(caller, local_sockid, reason.into())),
	})
}

impl<S> fmt::Debug for Listen<S> {
	fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
		f.debug_struct("Listen")
			.field("from", &self.from)
			.field("local_sockid", &self.local_sockid)
			.finish_non_exhaustive()
	}
}

impl Listen<ConclusionWait> {
	/// A listener that has already answered an induction from `from` with `cookie`, and now waits
	/// for the conclusion.
	pub(crate) fn concluding(
		init_settings: ConnInitSettings,
		local_sockid: SocketId,
		rng: Rng,
		from: SocketAddr,
		cookie: i32,
	) -> Self {
		Listen {
			init_settings,
			local_sockid,
			rng,
			from,
			state: ConclusionWait { cookie },
		}
	}

	pub(crate) fn handle_packet(self, now: Instant, packet: Packet) -> ListenPacketOutcome {
		let (timestamp, shake) = match super::handshake(packet) {
			Ok(hs) => hs,
			Err(e) => return ListenPacketOutcome::NotHandled(e),
		};
		let cookie = self.state.cookie;
		let refuse = |reason| ListenPacketOutcome::Reject(refusal(self.local_sockid, &shake, timestamp, reason));
		ListenPacketOutcome::NotHandled(match api::advance(Phase::Listener(cookie), &shake, true) {
			Step::Proceed => {
				let sid = match &shake.info {
					api::HandshakeVsInfo::V5(info) => info.sid.clone(),
					api::HandshakeVsInfo::V4(_) => None,
				};
				let Ok(stream_id) = sid.map(TryInto::try_into).transpose() else {
					return refuse(CoreRejectReason::Rogue.into());
				};
				let state = AccessControlWait {
					timestamp,
					shake,
					arrived: now,
				};
				let waiting = Listen {
					init_settings: self.init_settings,
					local_sockid: self.local_sockid,
					rng: self.rng,
					from: self.from,
					state,
				};
				return ListenPacketOutcome::RequestAccess(Box::new(waiting), stream_id);
			}
			Step::Refuse(reason) => return refuse(reason),
			Step::WrongCookie => ConnectError::InvalidHandshakeCookie(cookie, shake.syn_cookie),
			Step::WrongVersion(version) => ConnectError::UnsupportedProtocolVersion(version),
			_ => ConnectError::ConclusionExpected,
		})
	}
}

impl Listen<AccessControlWait> {
	/// The size of the keys the caller sent, if it sent any.
	pub(crate) fn key_size(&self) -> Option<KeySize> {
		let length = u16::try_from(api::offered(&self.state.shake)?).ok()?;
		KeySize::try_from(length).ok()
	}

	/// Refuse the caller with `reason`, returning what to tell it.
	pub(crate) fn reject(self, reason: RejectReason) -> Packet {
		refusal(self.local_sockid, &self.state.shake, self.state.timestamp, reason)
	}

	/// Open the connection under `encryption`, or in plaintext. Fails if the caller asked for something
	/// else, with the refusal to send it.
	///
	/// The connection's clock starts when the conclusion arrived, and reads the caller's from its stamp.
	/// It sends the response itself, stamped as it leaves: libsrt anchors the listener's clock at the
	/// response's arrival, so a stamp from before a slow verdict would delay its playout by the wait.
	pub(crate) fn accept(mut self, encryption: Option<Encryption>) -> Result<Opened, (Box<Packet>, RejectReason)> {
		self.init_settings.encryption = encryption;
		self.answer().map_err(|reason| (Box::new(self.reject(reason)), reason))
	}

	fn answer(&mut self) -> Result<Opened, RejectReason> {
		// Stateless inductions yield no RTT sample. Use libsrt's initial estimate.
		const INITIAL_RTT: Duration = Duration::from_millis(100);
		let AccessControlWait {
			timestamp,
			shake,
			arrived,
		} = &self.state;
		let settings = &self.init_settings;
		let terms = settings.terms(self.local_sockid);
		let (agreed, cipher) = match api::access(terms, shake) {
			Access::Plain(agreed) => (agreed, None),
			Access::Unwrap(agreed) => (agreed, Some(unwrap(settings, shake, &mut self.rng)?)),
			Access::Refuse(code) => return Err(code.try_into().expect("a refusal's code")),
		};
		let key_size = cipher
			.as_ref()
			.map_or(0, |cipher| cipher.stream_keys.key_size().as_raw());
		let clock = (arrived.saturating_sub(INITIAL_RTT / 2), INITIAL_RTT);
		let arrival = (self.from, *arrived, *timestamp);
		Ok(Opened {
			settings: settings.open(agreed, self.local_sockid, shake, arrival, clock),
			cipher,
			response: Some(api::consent(terms, shake, agreed, key_size)),
		})
	}
}

/// The keys that a caller asks to be read with.
fn keys(shake: &HandshakeControlInfo) -> Option<&KeyingMaterialMessage> {
	match &shake.info {
		api::HandshakeVsInfo::V5(api::HsV5Info {
			ext_km: Some(SrtControlPacket::KeyRefreshRequest(keys)),
			..
		}) => Some(keys),
		_ => None,
	}
}

/// The caller's keys. Their own length has to meet the listener's minimum, whatever size the header
/// advertises.
fn unwrap(
	settings: &ConnInitSettings,
	shake: &HandshakeControlInfo,
	rng: &mut Rng,
) -> Result<CipherSettings, RejectReason> {
	let (Some(encryption), Some(keys)) = (&settings.encryption, keys(shake)) else {
		return Err(CoreRejectReason::Unsecure.into());
	};
	CipherSettings::new(encryption, &settings.key_refresh, keys, rng).map_err(|error| {
		match error {
			KeyMaterialError::KeyTooShort => CoreRejectReason::Unsecure,
			_ => CoreRejectReason::BadSecret,
		}
		.into()
	})
}

#[cfg(test)]
mod test;
