//! One peer connection: ICE, then DTLS over the path it finds, then SRTP under the keys that gives.
use crate::{
	Error, Extension, IceAgent, IceConfig, RtcpPacket, RtpPacket, Setup, SharedRing, SrtpKey, SrtpProfile,
	SrtpReceiver, SrtpSender, Transmit, ViewerCursor,
	api::{
		self, DtlsEvent, DtlsInputOutcome, DtlsPollDecision, InputAction, PollError, SessionCore, Time, TransmitAction,
	},
	ice::REPLY,
	identity::{DtlsIdentity, fingerprint},
	parse_rtcp, write_rtcp_compound,
};
#[cfg(test)]
use api::{DtlsStep, Gate};
pub use api::{SessionFailure, SessionState};
use dimpl::{Dtls, DtlsCertificate, Output, UnexpectedMessageError};
use std::{
	fmt,
	net::SocketAddr,
	num::NonZeroUsize,
	sync::Arc,
	time::{Duration, Instant},
};

/// An error from a [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionError {
	/// Only this call failed. The session goes on.
	Packet(Error),
	/// The session is over. Every later call fails the same way.
	Failed(SessionFailure),
}

impl From<Error> for SessionError {
	fn from(error: Error) -> Self {
		Self::Packet(error)
	}
}

impl fmt::Display for SessionError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let text = match self {
			Self::Packet(error) => return error.fmt(f),
			Self::Failed(SessionFailure::Ice) => "no path to the peer, or it stopped consenting",
			Self::Failed(SessionFailure::Dtls) => "DTLS handshake failed",
			Self::Failed(SessionFailure::Fingerprint) => "peer certificate is not the one signaled",
			Self::Failed(SessionFailure::Profile) => "peer agreed on no SRTP profile",
			Self::Failed(SessionFailure::Closed) => "session closed",
		};
		f.write_str(text)
	}
}
impl std::error::Error for SessionError {}

/// How to build a [`Session`].
#[derive(Clone)]
#[non_exhaustive]
pub struct SessionConfig {
	pub ice: IceConfig,
	pub identity: DtlsIdentity,
	/// What the answer settled on for this side: `Active` starts the handshake, and `Passive`
	/// waits for it.
	pub setup: Setup,
	/// The SHA-256 of the peer's certificate, from its description.
	pub remote_fingerprint: [u8; 32],
	/// The largest datagram for [`Session::poll_transmit`] to write. 1200 bytes by default, which
	/// every path should carry. Media is as large as the caller makes it: the
	/// [`Packetizer`](crate::Packetizer) budget, and then the header, extensions and tag.
	pub mtu: usize,
	/// How many sources the peer may send from, counting media, RTX and RTCP senders. 64 by default.
	pub max_sources: NonZeroUsize,
}

impl SessionConfig {
	pub fn new(ice: IceConfig, identity: DtlsIdentity, setup: Setup, remote_fingerprint: [u8; 32]) -> Self {
		Self {
			ice,
			identity,
			setup,
			remote_fingerprint,
			mtu: 1200,
			max_sources: const { NonZeroUsize::new(64).unwrap() },
		}
	}
}

/// What a datagram held.
#[derive(Debug)]
pub enum Received<'a> {
	/// Something for the session itself.
	Handled,
	/// Nothing of use, for this reason. Anyone can send such a datagram, so it changes nothing.
	Dropped(Error),
	/// Authentic media.
	Rtp(RtpPacket<'a>),
	/// Authentic reports and feedback. It may be empty, as members of other types are skipped.
	/// Answer a NACK with [`Session::retransmit`].
	Rtcp(Vec<RtcpPacket>),
}

/// One peer's connection, without sockets, threads or a clock.
///
/// After [`new`](Self::new) and after every call to [`handle_input`](Self::handle_input), call
/// [`poll_transmit`](Self::poll_transmit) until it returns `None`. Do so again at
/// [`deadline`](Self::deadline) if nothing arrives first. `now` is monotonic time since any fixed
/// origin.
///
/// Media flows once [`state`](Self::state) is `Connected`: the peer consents to the path, proved
/// that it holds the certificate from the signaling, and agreed on keys. Any
/// [`SessionError::Failed`] is final.
///
/// The handshake times out from its first message on. A `Passive` session whose peer keeps
/// consenting but never starts one stays `Securing`, so limit that time yourself.
///
/// ```no_run
/// # use kodecs_webrtc::*;
/// # use std::{net::UdpSocket, time::Instant};
/// # fn run(session: &mut Session, socket: &UdpSocket) -> Result<(), Box<dyn std::error::Error>> {
/// let origin = Instant::now();
/// let mut buffer = [0; 2048];
/// loop {
///     while let Some(sent) = session.poll_transmit(origin.elapsed(), &mut buffer)? {
///         socket.send_to(&buffer[..sent.len], sent.remote)?;
///     }
///     let wait = session.deadline().map(|at| at.saturating_sub(origin.elapsed()));
///     socket.set_read_timeout(wait.map(|wait| wait.max(std::time::Duration::from_millis(1))))?;
///     let (len, remote) = match socket.recv_from(&mut buffer) {
///         Ok(received) => received,
///         Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => continue,
///         Err(error) => return Err(error.into()),
///     };
///     match session.handle_input(origin.elapsed(), socket.local_addr()?, remote, &mut buffer[..len])? {
///         Received::Rtp(packet) => println!("{} bytes of media", packet.payload.len()),
///         Received::Rtcp(reports) => println!("{reports:?}"),
///         Received::Handled | Received::Dropped(_) => {}
///     }
/// }
/// # }
/// ```
pub struct Session(SessionInner<DimplEngine>);

/// Narrow DTLS record I/O boundary so `dimpl` can be swapped for native Rattle DTLS cleanly.
pub(crate) trait DtlsEngine {
	fn is_active(&self) -> bool;
	fn handle_timeout(&mut self, now: Duration) -> Result<(), ()>;
	/// `Ok(true)` for accepted, `Ok(false)` for an ignored unrecognized auto-detect message, `Err(())` on fatal error.
	fn handle_packet(&mut self, data: &[u8]) -> Result<bool, ()>;
	fn poll_output<'a>(&mut self, out: &'a mut [u8]) -> DtlsOutput<'a>;
	fn close(&mut self) -> Result<(), ()>;
	fn last_error(&self) -> Option<&(dyn std::error::Error + 'static)>;
}

pub(crate) enum DtlsOutput<'a> {
	Packet(usize),
	BufferTooSmall(usize),
	Timeout(Duration),
	Connected,
	PeerCert(&'a [u8]),
	KeyingMaterial(zeroize::Zeroizing<Vec<u8>>, SrtpProfile),
	UnsupportedKeyingMaterial,
	CloseNotify,
	Other,
}

struct DimplEngine {
	dtls: Dtls,
	clock: Clock,
	error: Option<dimpl::Error>,
}

impl DimplEngine {
	fn new(now: Duration, mtu: usize, identity: &DtlsIdentity, active: bool) -> Result<Self, SessionError> {
		let clock = Clock::new(now);
		let certificate = DtlsCertificate {
			certificate: identity.certificate().to_vec(),
			private_key: identity.private_key().to_vec(),
		};
		let config = dtls_config(mtu).map_err(|_| SessionError::Failed(SessionFailure::Dtls))?;
		let mut dtls = Dtls::new_auto(Arc::new(config), certificate, clock.epoch);
		dtls.set_active(active);
		Ok(Self {
			dtls,
			clock,
			error: None,
		})
	}
}

impl DtlsEngine for DimplEngine {
	fn is_active(&self) -> bool {
		self.dtls.is_active()
	}

	fn handle_timeout(&mut self, now: Duration) -> Result<(), ()> {
		let at = self.clock.instant(now);
		self.dtls.handle_timeout(at).map_err(|error| {
			self.error = Some(error);
		})
	}

	fn handle_packet(&mut self, data: &[u8]) -> Result<bool, ()> {
		match self.dtls.handle_packet(data) {
			Ok(()) => Ok(true),
			// The one error that leaves the engine as it was. A flight that arrives out of order
			// causes it too, when the ServerHello that tells the version is not first.
			Err(dimpl::Error::UnexpectedMessage(UnexpectedMessageError::UnrecognizedAutoServerResponse)) => Ok(false),
			Err(error) => {
				self.error = Some(error);
				Err(())
			}
		}
	}

	fn poll_output<'a>(&mut self, out: &'a mut [u8]) -> DtlsOutput<'a> {
		match self.dtls.poll_output(out) {
			Output::Packet(packet) => DtlsOutput::Packet(packet.len()),
			Output::BufferTooSmall { needed } => DtlsOutput::BufferTooSmall(needed),
			Output::Timeout(deadline) => DtlsOutput::Timeout(self.clock.since_origin(deadline)),
			Output::Connected => DtlsOutput::Connected,
			Output::PeerCert(certificate) => DtlsOutput::PeerCert(certificate),
			Output::KeyingMaterial(material, profile) => match map_profile(profile) {
				Some(profile) => DtlsOutput::KeyingMaterial(zeroize::Zeroizing::new(material.to_vec()), profile),
				None => DtlsOutput::UnsupportedKeyingMaterial,
			},
			Output::CloseNotify => DtlsOutput::CloseNotify,
			// Data channels are out of scope, and no SDP written here offers one.
			_ => DtlsOutput::Other,
		}
	}

	fn close(&mut self) -> Result<(), ()> {
		self.dtls.close().map_err(|_| ())
	}

	fn last_error(&self) -> Option<&(dyn std::error::Error + 'static)> {
		self.error.as_ref().map(|error| error as _)
	}
}

pub(crate) struct SessionInner<D> {
	ice: IceAgent,
	core: SessionCore,
	dtls: D,
	remote_fingerprint: [u8; 32],
	max_sources: NonZeroUsize,
	srtp: Option<(SrtpSender, SrtpReceiver)>,
	/// The answer to a connectivity check, until it is polled.
	reply: Option<Transmit>,
	reply_data: [u8; REPLY],
}

fn time(now: Duration) -> Time {
	Time {
		secs: now.as_secs(),
		nanos: now.subsec_nanos(),
	}
}

fn duration(at: Time) -> Duration {
	Duration::new(at.secs, at.nanos)
}

/// The caller's time on the engine's clock, which only takes `Instant`s.
struct Clock {
	start: Duration,
	epoch: Instant,
	latest: Instant,
}

impl Clock {
	fn new(start: Duration) -> Self {
		let epoch = Instant::now();
		Self {
			start,
			epoch,
			latest: epoch,
		}
	}

	/// Never earlier than the last answer. An `Instant` past the end of time stops there instead.
	fn instant(&mut self, now: Duration) -> Instant {
		let elapsed = now.saturating_sub(self.start);
		let at = self.epoch.checked_add(elapsed).unwrap_or(self.latest);
		self.latest = self.latest.max(at);
		self.latest
	}

	fn since_origin(&self, at: Instant) -> Duration {
		self.start.saturating_add(at.saturating_duration_since(self.epoch))
	}
}

/// The largest peer certificate to take, far above any self-signed one.
#[cfg(test)]
const CERTIFICATE: usize = 1 << 16;

/// Room for a peer certificate that is larger than a datagram, unless it is too large.
fn room(needed: usize) -> Option<Vec<u8>> {
	let mut room = Vec::new();
	if !api::certificate_room_allowed(needed) || room.try_reserve_exact(needed).is_err() {
		return None;
	}
	room.resize(needed, 0);
	Some(room)
}

impl fmt::Debug for Session {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Session")
			.field("ice", &self.0.ice)
			.field("state", &self.0.core.state())
			.finish_non_exhaustive()
	}
}

fn dtls_config(mtu: usize) -> Result<dimpl::Config, dimpl::Error> {
	dimpl::Config::builder()
		.mtu(mtu)
		.srtp_profiles(&[
			dimpl::SrtpProfile::AEAD_AES_128_GCM,
			dimpl::SrtpProfile::AES128_CM_SHA1_80,
		])
		// ICE already proved the peer's address.
		.use_server_cookie(false)
		// RFC 9147 section 5.8.2 allows less than a second where delay matters. Doubling seven
		// times outlasts the 30 seconds that consent does.
		.flight_start_rto(Duration::from_millis(250))
		.flight_retries(7)
		.build()
}

fn map_profile(profile: dimpl::SrtpProfile) -> Option<SrtpProfile> {
	match profile {
		dimpl::SrtpProfile::AEAD_AES_128_GCM => Some(SrtpProfile::AeadAes128Gcm),
		dimpl::SrtpProfile::AES128_CM_SHA1_80 => Some(SrtpProfile::Aes128CmSha1_80),
		_ => None,
	}
}

/// RFC 5764 section 4.2: both keys, the client's first, then both salts.
fn split_srtp_keys(material: &[u8], profile: SrtpProfile, client: bool) -> Result<(SrtpKey, SrtpKey), Error> {
	let split = api::split_keying_material(material.len(), profile, client)?;
	let make = |(ks, ke), (ss, se)| {
		let mut key = zeroize::Zeroizing::new([0; 16]);
		key.copy_from_slice(&material[ks..ke]);
		SrtpKey::new(profile, *key, &material[ss..se])
	};
	Ok((
		make(split.local_key, split.local_salt)?,
		make(split.remote_key, split.remote_salt)?,
	))
}

#[cfg(test)]
fn srtp_keys(material: &[u8], profile: dimpl::SrtpProfile, client: bool) -> Result<(SrtpKey, SrtpKey), Error> {
	let profile = map_profile(profile).ok_or(Error::Credentials)?;
	split_srtp_keys(material, profile, client)
}

impl<D: DtlsEngine> SessionInner<D> {
	pub(crate) fn with_engine(
		core: SessionCore,
		ice: IceAgent,
		dtls: D,
		remote_fingerprint: [u8; 32],
		max_sources: NonZeroUsize,
	) -> Self {
		Self {
			ice,
			core,
			dtls,
			remote_fingerprint,
			max_sources,
			srtp: None,
			reply: None,
			reply_data: [0; REPLY],
		}
	}

	pub(crate) fn ice(&self) -> &IceAgent {
		&self.ice
	}

	pub(crate) fn add_remote(&mut self, remote: SocketAddr, priority: u32) -> Result<(), SessionError> {
		self.core.verdict().map_err(SessionError::Failed)?;
		Ok(self.ice.add_remote(remote, priority)?)
	}

	pub(crate) fn state(&self) -> SessionState {
		self.core.state()
	}

	pub(crate) fn dtls_error(&self) -> Option<&(dyn std::error::Error + 'static)> {
		self.dtls.last_error()
	}

	pub(crate) fn handle_input<'a>(
		&mut self,
		now: Duration,
		local: SocketAddr,
		remote: SocketAddr,
		data: &'a mut [u8],
	) -> Result<Received<'a>, SessionError> {
		let now = duration(self.core.begin_step(time(now)).map_err(SessionError::Failed)?);
		let ice_state = self.ice.state(now);
		let proven = self.ice.proven(now, local, remote);
		let selected = self.ice.selected(now).is_some();
		let action = self
			.core
			.route_input(ice_state, data, proven, selected)
			.map_err(SessionError::Failed)?;
		match action {
			InputAction::Drop(error) => Ok(Received::Dropped(error)),
			InputAction::Stun => {
				let reply = self.ice.handle(now, local, remote, data, &mut self.reply_data);
				let has_reply = matches!(reply, Ok(Some(_)));
				if let Ok(Some(len)) = reply {
					self.reply = Some(Transmit { local, remote, len });
				}
				self.core
					.on_stun_result(self.ice.state(now), has_reply)
					.map_err(SessionError::Failed)?;
				Ok(match reply {
					Ok(_) => Received::Handled,
					Err(error) => Received::Dropped(error),
				})
			}
			InputAction::Dtls => {
				let outcome = if self.dtls.handle_timeout(now).is_err() {
					DtlsInputOutcome::TimeoutFailed
				} else {
					match self.dtls.handle_packet(data) {
						Ok(true) => DtlsInputOutcome::Accepted,
						Ok(false) => DtlsInputOutcome::UnrecognizedAuto,
						Err(()) => DtlsInputOutcome::Failed,
					}
				};
				match self.core.on_dtls_input(outcome).map_err(SessionError::Failed)? {
					true => Ok(Received::Handled),
					false => Ok(Received::Dropped(Error::Protocol)),
				}
			}
			InputAction::Rtp => {
				let Some((_, receiver)) = self.srtp.as_mut() else {
					return Ok(Received::Dropped(Error::NotReady));
				};
				let received = receiver
					.unprotect_rtp(data)
					.and_then(RtpPacket::parse)
					.map(Received::Rtp);
				Ok(received.unwrap_or_else(Received::Dropped))
			}
			InputAction::Rtcp => {
				let Some((_, receiver)) = self.srtp.as_mut() else {
					return Ok(Received::Dropped(Error::NotReady));
				};
				// One feedback message describes at most this many packets, so more is no honest report.
				let open = receiver.unprotect_rtcp(data);
				let received = open
					.and_then(|data| parse_rtcp(data, u16::MAX.into()))
					.map(Received::Rtcp);
				Ok(received.unwrap_or_else(Received::Dropped))
			}
		}
	}

	pub(crate) fn poll_transmit(&mut self, now: Duration, out: &mut [u8]) -> Result<Option<Transmit>, SessionError> {
		let now = duration(self.core.begin_step(time(now)).map_err(SessionError::Failed)?);
		let action = self
			.core
			.begin_poll(self.ice.state(now), out.len())
			.map_err(|e| match e {
				PollError::Packet(error) => SessionError::Packet(error),
				PollError::Failed(failure) => SessionError::Failed(failure),
			})?;
		if action == TransmitAction::SendReply
			&& let Some(reply) = self.reply.take()
		{
			out[..reply.len].copy_from_slice(&self.reply_data[..reply.len]);
			return Ok(Some(reply));
		}
		if let Some(check) = self.ice.poll(now, out)? {
			return Ok(Some(check));
		}
		let selected_path = self.ice.selected(now);
		let next = self
			.core
			.after_ice_poll(self.ice.state(now), selected_path.is_some())
			.map_err(SessionError::Failed)?;
		let Some((local, remote)) = selected_path else {
			return Ok(None);
		};
		match next {
			TransmitAction::Done => Ok(None),
			TransmitAction::DtlsTimeout => {
				if self.dtls.handle_timeout(now).is_err() {
					return Err(SessionError::Failed(self.core.on_dtls_timeout_failed()));
				}
				Ok(self.poll_dtls(out)?.map(|len| Transmit { local, remote, len }))
			}
			TransmitAction::PollDtls => Ok(self.poll_dtls(out)?.map(|len| Transmit { local, remote, len })),
			TransmitAction::SendReply | TransmitAction::PollIce => Ok(None),
		}
	}

	fn poll_dtls(&mut self, out: &mut [u8]) -> Result<Option<usize>, SessionError> {
		while self.core.is_dirty() {
			let mut large;
			let mut oversized = false;
			let mut output = self.dtls.poll_output(out);
			if let DtlsOutput::BufferTooSmall(needed) = output {
				// Only a certificate may be larger than a datagram, as the engine splits its own
				// messages to fit the MTU.
				oversized = true;
				let Some(room) = room(needed) else {
					self.core
						.on_dtls_output(DtlsEvent::OversizedTooLarge)
						.map_err(SessionError::Failed)?;
					return Ok(None);
				};
				large = room;
				output = self.dtls.poll_output(&mut large);
			}
			let (event, packet_len) = match output {
				DtlsOutput::Packet(len) => (DtlsEvent::Packet(oversized), len),
				DtlsOutput::BufferTooSmall(_) => (DtlsEvent::OversizedTooLarge, 0),
				DtlsOutput::Timeout(deadline) => (DtlsEvent::Timeout(time(deadline)), 0),
				DtlsOutput::Connected => (DtlsEvent::Connected, 0),
				DtlsOutput::PeerCert(certificate) => (
					DtlsEvent::PeerCert(fingerprint(certificate) == self.remote_fingerprint),
					0,
				),
				DtlsOutput::KeyingMaterial(material, profile) => {
					// Without keys, `settle` fails the finished handshake.
					let valid = match split_srtp_keys(&material, profile, self.dtls.is_active()) {
						Ok((ours, theirs)) => {
							self.srtp = Some((SrtpSender::new(ours), SrtpReceiver::new(theirs, self.max_sources)));
							true
						}
						Err(_) => false,
					};
					(DtlsEvent::Keys(valid), 0)
				}
				DtlsOutput::UnsupportedKeyingMaterial => (DtlsEvent::Keys(false), 0),
				DtlsOutput::CloseNotify => (DtlsEvent::CloseNotify, 0),
				DtlsOutput::Other => (DtlsEvent::Other, 0),
			};
			match self.core.on_dtls_output(event).map_err(SessionError::Failed)? {
				DtlsPollDecision::EmitPacket => return Ok(Some(packet_len)),
				DtlsPollDecision::Continue => {}
				DtlsPollDecision::Done => return Ok(None),
			}
		}
		Ok(None)
	}

	pub(crate) fn deadline(&self) -> Option<Duration> {
		self.core.verdict().ok()?;
		let now = duration(self.core.now());
		let selected = self.ice.selected(now).is_some();
		let ice_deadline = self.ice.deadline().map(time);
		self.core.deadline(selected, ice_deadline).map(duration)
	}

	pub(crate) fn close(&mut self) {
		if !self.core.begin_close() {
			return;
		}
		// Without a finished handshake there is nobody to tell.
		let ok = self.dtls.close().is_ok();
		self.core.finish_close(ok);
	}

	/// The path and keys to send media with.
	fn sender(&mut self, now: Duration) -> Result<(Transmit, &mut SrtpSender), SessionError> {
		let now = duration(self.core.begin_step(time(now)).map_err(SessionError::Failed)?);
		let selected = self.ice.selected(now);
		let allowed = self
			.core
			.can_send(self.ice.state(now), selected.is_some())
			.map_err(SessionError::Failed)?;
		if !allowed {
			return Err(Error::NotReady.into());
		}
		let (local, remote) = selected.ok_or(Error::NotReady)?;
		let (sender, _) = self.srtp.as_mut().ok_or(Error::NotReady)?;
		Ok((Transmit { local, remote, len: 0 }, sender))
	}

	pub(crate) fn send(
		&mut self,
		now: Duration,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<Transmit>, SessionError> {
		let (path, sender) = self.sender(now)?;
		let len = sender.send(ring, viewer, profile, extensions, out)?;
		Ok(len.map(|len| Transmit { len, ..path }))
	}

	#[expect(clippy::too_many_arguments, reason = "`send` and the sequence number")]
	pub(crate) fn retransmit(
		&mut self,
		now: Duration,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<Transmit>, SessionError> {
		let (path, sender) = self.sender(now)?;
		let len = sender.retransmit(ring, viewer, sequence, profile, extensions, out)?;
		Ok(len.map(|len| Transmit { len, ..path }))
	}

	pub(crate) fn send_rtp(
		&mut self,
		now: Duration,
		packet: &RtpPacket<'_>,
		out: &mut [u8],
	) -> Result<Transmit, SessionError> {
		let (path, sender) = self.sender(now)?;
		let len = packet.write(out)?;
		let len = sender.protect_rtp(out, len)?;
		Ok(Transmit { len, ..path })
	}

	pub(crate) fn send_rtcp(
		&mut self,
		now: Duration,
		packets: &[RtcpPacket],
		out: &mut [u8],
	) -> Result<Transmit, SessionError> {
		let (path, sender) = self.sender(now)?;
		let len = write_rtcp_compound(packets, out)?;
		let len = sender.protect_rtcp(out, len)?;
		Ok(Transmit { len, ..path })
	}
}

impl Session {
	/// Fails with `Packet` for a configuration that cannot work, such as a `setup` of `ActPass`.
	pub fn new(now: Duration, config: SessionConfig) -> Result<Self, SessionError> {
		let core = SessionCore::new(time(now), config.setup, config.mtu)?;
		let ice = IceAgent::new(now, config.ice)?;
		let dtls = DimplEngine::new(now, config.mtu, &config.identity, core.is_active())?;
		Ok(Self(SessionInner::with_engine(
			core,
			ice,
			dtls,
			config.remote_fingerprint,
			config.max_sources,
		)))
	}

	/// The ICE agent, such as for [`IceMux::learn`](crate::IceMux::learn).
	pub fn ice(&self) -> &IceAgent {
		self.0.ice()
	}

	/// Check a candidate the peer offered. See [`IceAgent::add_remote`].
	pub fn add_remote(&mut self, remote: SocketAddr, priority: u32) -> Result<(), SessionError> {
		self.0.add_remote(remote, priority)
	}

	/// The state as of the latest call that took a time.
	pub fn state(&self) -> SessionState {
		self.0.state()
	}

	/// Why the DTLS engine failed, for a log. `None` if the session refused the peer's certificate
	/// itself, such as for its size.
	pub fn dtls_error(&self) -> Option<&(dyn std::error::Error + 'static)> {
		self.0.dtls_error()
	}

	/// Handle a datagram that arrived at `local` from `remote`, decrypting it in place. Poll before
	/// the next one, or DTLS messages are dropped and sent again later.
	///
	/// A bad datagram is `Dropped`. An error always ends the session.
	pub fn handle_input<'a>(
		&mut self,
		now: Duration,
		local: SocketAddr,
		remote: SocketAddr,
		data: &'a mut [u8],
	) -> Result<Received<'a>, SessionError> {
		self.0.handle_input(now, local, remote, data)
	}

	/// Write the next datagram that the session itself sends. `out` needs the configured MTU, and
	/// one that is short fails without consuming anything.
	pub fn poll_transmit(&mut self, now: Duration, out: &mut [u8]) -> Result<Option<Transmit>, SessionError> {
		self.0.poll_transmit(now, out)
	}

	/// When to poll if nothing arrives first. `None` once failed.
	pub fn deadline(&self) -> Option<Duration> {
		self.0.deadline()
	}

	/// Tell the peer goodbye. Poll until that fails with `Closed`. Media stops at once.
	pub fn close(&mut self) {
		self.0.close();
	}

	/// Write a viewer's next packet from the shared history. See [`SrtpSender::send`].
	pub fn send(
		&mut self,
		now: Duration,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<Transmit>, SessionError> {
		self.0.send(now, ring, viewer, profile, extensions, out)
	}

	/// Answer one sequence number of a NACK. See [`SrtpSender::retransmit`].
	#[expect(clippy::too_many_arguments, reason = "`send` and the sequence number")]
	pub fn retransmit(
		&mut self,
		now: Duration,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<Transmit>, SessionError> {
		self.0.retransmit(now, ring, viewer, sequence, profile, extensions, out)
	}

	/// Write a packet that comes from no shared history.
	pub fn send_rtp(
		&mut self,
		now: Duration,
		packet: &RtpPacket<'_>,
		out: &mut [u8],
	) -> Result<Transmit, SessionError> {
		self.0.send_rtp(now, packet, out)
	}

	/// Write reports or feedback as one compound packet.
	pub fn send_rtcp(
		&mut self,
		now: Duration,
		packets: &[RtcpPacket],
		out: &mut [u8],
	) -> Result<Transmit, SessionError> {
		self.0.send_rtcp(now, packets, out)
	}
}

#[cfg(test)]
mod test;
