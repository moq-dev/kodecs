//! One peer connection: ICE, then DTLS over the path it finds, then SRTP under the keys that gives.
use crate::{
	Error, Extension, IceAgent, IceConfig, RtcpPacket, RtpPacket, Setup, SharedRing, SrtpKey, SrtpProfile,
	SrtpReceiver, SrtpSender, Transmit, ViewerCursor,
	api::{self, DtlsStep, Gate, Protocol, demux},
	ice::REPLY,
	identity::{DtlsIdentity, fingerprint},
	parse_rtcp, write_rtcp_compound,
};
pub use api::{SessionFailure, SessionState};
use dimpl::{Dtls, DtlsCertificate, Output, UnexpectedMessageError};
use std::{
	fmt,
	net::SocketAddr,
	num::NonZeroUsize,
	panic::{RefUnwindSafe, UnwindSafe},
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
pub struct Session {
	ice: IceAgent,
	gate: Gate,
	dtls: Dtls,
	/// The engine holds output, or was not polled yet.
	dirty: bool,
	dtls_deadline: Option<Instant>,
	dtls_error: Option<dimpl::Error>,
	closing: bool,
	remote_fingerprint: [u8; 32],
	max_sources: NonZeroUsize,
	srtp: Option<(SrtpSender, SrtpReceiver)>,
	/// The answer to a connectivity check, until it is polled.
	reply: Option<Transmit>,
	reply_data: [u8; REPLY],
	mtu: usize,
	clock: Clock,
	now: Duration,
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
const CERTIFICATE: usize = 1 << 16;

/// Room for a peer certificate that is larger than a datagram, unless it is too large.
fn room(needed: usize) -> Option<Vec<u8>> {
	let mut room = Vec::new();
	if needed > CERTIFICATE || room.try_reserve_exact(needed).is_err() {
		return None;
	}
	room.resize(needed, 0);
	Some(room)
}

// Every operation on the core is proven not to panic, and nothing here is shared.
impl RefUnwindSafe for Session {}
impl UnwindSafe for Session {}

impl fmt::Debug for Session {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Session")
			.field("ice", &self.ice)
			.field("state", &self.gate.state())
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

/// RFC 5764 section 4.2: both keys, the client's first, then both salts.
fn srtp_keys(material: &[u8], profile: dimpl::SrtpProfile, client: bool) -> Result<(SrtpKey, SrtpKey), Error> {
	let (profile, salt) = match profile {
		dimpl::SrtpProfile::AEAD_AES_128_GCM => (SrtpProfile::AeadAes128Gcm, 12),
		dimpl::SrtpProfile::AES128_CM_SHA1_80 => (SrtpProfile::Aes128CmSha1_80, 14),
		_ => return Err(Error::Credentials),
	};
	if material.len() != 2 * (16 + salt) {
		return Err(Error::Credentials);
	}
	let key = |i: usize| {
		let mut key = zeroize::Zeroizing::new([0; 16]);
		key.copy_from_slice(&material[16 * i..16 * (i + 1)]);
		SrtpKey::new(profile, *key, &material[32 + salt * i..32 + salt * (i + 1)])
	};
	Ok(if client { (key(0)?, key(1)?) } else { (key(1)?, key(0)?) })
}

impl Session {
	/// Fails with `Packet` for a configuration that cannot work, such as a `setup` of `ActPass`.
	pub fn new(now: Duration, config: SessionConfig) -> Result<Self, SessionError> {
		let active = match config.setup {
			Setup::Active => true,
			Setup::Passive => false,
			Setup::ActPass => return Err(Error::Credentials.into()),
		};
		// Room for the largest connectivity check, and what a UDP datagram holds.
		if !(592..=65507).contains(&config.mtu) {
			return Err(Error::Limit.into());
		}
		let ice = IceAgent::new(now, config.ice)?;
		let clock = Clock::new(now);
		let certificate = DtlsCertificate {
			certificate: config.identity.certificate().to_vec(),
			private_key: config.identity.private_key().to_vec(),
		};
		let dtls = dtls_config(config.mtu).map_err(|_| SessionError::Failed(SessionFailure::Dtls))?;
		let mut dtls = Dtls::new_auto(Arc::new(dtls), certificate, clock.epoch);
		dtls.set_active(active);
		Ok(Self {
			ice,
			gate: Gate::new(),
			dtls,
			dirty: true,
			dtls_deadline: Some(clock.epoch),
			dtls_error: None,
			closing: false,
			remote_fingerprint: config.remote_fingerprint,
			max_sources: config.max_sources,
			srtp: None,
			reply: None,
			reply_data: [0; REPLY],
			mtu: config.mtu,
			clock,
			now,
		})
	}

	/// The ICE agent, such as for [`IceMux::learn`](crate::IceMux::learn).
	pub fn ice(&self) -> &IceAgent {
		&self.ice
	}

	/// Check a candidate the peer offered. See [`IceAgent::add_remote`].
	pub fn add_remote(&mut self, remote: SocketAddr, priority: u32) -> Result<(), SessionError> {
		self.verdict()?;
		Ok(self.ice.add_remote(remote, priority)?)
	}

	/// The state as of the latest call that took a time.
	pub fn state(&self) -> SessionState {
		self.gate.state()
	}

	/// Why the DTLS engine failed, for a log. `None` if the session refused the peer's certificate
	/// itself, such as for its size.
	pub fn dtls_error(&self) -> Option<&(dyn std::error::Error + 'static)> {
		self.dtls_error.as_ref().map(|error| error as _)
	}

	fn verdict(&self) -> Result<(), SessionError> {
		match self.gate.state() {
			SessionState::Failed(failure) => Err(SessionError::Failed(failure)),
			_ => Ok(()),
		}
	}

	fn advance(&mut self, now: Duration) -> Result<(), SessionError> {
		self.verdict()?;
		self.now = self.now.max(now);
		self.gate.ice(self.ice.state(self.now));
		self.verdict()
	}

	fn dtls_failed(&mut self, error: dimpl::Error) -> SessionError {
		self.dtls_error = Some(error);
		self.gate.dtls(DtlsStep::Failed);
		SessionError::Failed(SessionFailure::Dtls)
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
		self.advance(now)?;
		let Some(protocol) = demux(data) else {
			return Ok(Received::Dropped(Error::Protocol));
		};
		if protocol == Protocol::Stun {
			let reply = self.ice.handle(self.now, local, remote, data, &mut self.reply_data);
			self.advance(now)?;
			return Ok(match reply {
				Ok(len) => {
					if let Some(len) = len {
						self.reply = Some(Transmit { local, remote, len });
					}
					Received::Handled
				}
				Err(error) => Received::Dropped(error),
			});
		}
		if !self.ice.proven(self.now, local, remote) {
			return Ok(Received::Dropped(Error::Candidate));
		}
		if protocol == Protocol::Dtls {
			return self.handle_dtls(data);
		}
		let connected = self.gate.state() == SessionState::Connected && !self.closing;
		let Some((_, receiver)) = self.srtp.as_mut().filter(|_| connected) else {
			return Ok(Received::Dropped(Error::NotReady));
		};
		let received = if protocol == Protocol::Rtp {
			receiver
				.unprotect_rtp(data)
				.and_then(RtpPacket::parse)
				.map(Received::Rtp)
		} else {
			// One feedback message describes at most this many packets, so more is no honest report.
			let open = receiver.unprotect_rtcp(data);
			open.and_then(|data| parse_rtcp(data, u16::MAX.into()))
				.map(Received::Rtcp)
		};
		Ok(received.unwrap_or_else(Received::Dropped))
	}

	fn handle_dtls<'a>(&mut self, data: &[u8]) -> Result<Received<'a>, SessionError> {
		// Before there is a path, no answer could leave. Before the last output did, the engine
		// may not take more. The peer sends its flight again either way.
		if self.dirty || self.ice.selected(self.now).is_none() {
			return Ok(Received::Dropped(Error::NotReady));
		}
		let at = self.clock.instant(self.now);
		if let Err(error) = self.dtls.handle_timeout(at) {
			return Err(self.dtls_failed(error));
		}
		self.dirty = true;
		match self.dtls.handle_packet(data) {
			Ok(()) => Ok(Received::Handled),
			// The one error that leaves the engine as it was. A flight that arrives out of order
			// causes it too, when the ServerHello that tells the version is not first.
			Err(dimpl::Error::UnexpectedMessage(UnexpectedMessageError::UnrecognizedAutoServerResponse)) => {
				Ok(Received::Dropped(Error::Protocol))
			}
			Err(error) => Err(self.dtls_failed(error)),
		}
	}

	/// Write the next datagram that the session itself sends. `out` needs the configured MTU, and
	/// one that is short fails without consuming anything.
	pub fn poll_transmit(&mut self, now: Duration, out: &mut [u8]) -> Result<Option<Transmit>, SessionError> {
		self.advance(now)?;
		if out.len() < self.mtu {
			return Err(Error::Short.into());
		}
		if let Some(reply) = self.reply.take() {
			out[..reply.len].copy_from_slice(&self.reply_data[..reply.len]);
			return Ok(Some(reply));
		}
		if let Some(check) = self.ice.poll(self.now, out)? {
			return Ok(Some(check));
		}
		self.advance(now)?;
		let Some((local, remote)) = self.ice.selected(self.now) else {
			return Ok(None);
		};
		let at = self.clock.instant(self.now);
		if self.dtls_deadline.is_some_and(|deadline| deadline <= at) {
			if let Err(error) = self.dtls.handle_timeout(at) {
				return Err(self.dtls_failed(error));
			}
			self.dtls_deadline = None;
			self.dirty = true;
		}
		Ok(self.poll_dtls(out)?.map(|len| Transmit { local, remote, len }))
	}

	fn poll_dtls(&mut self, out: &mut [u8]) -> Result<Option<usize>, SessionError> {
		while self.dirty {
			let mut large;
			let mut output = self.dtls.poll_output(out);
			let mut oversized = false;
			if let Output::BufferTooSmall { needed } = output {
				// Only a certificate may be larger than a datagram, as the engine splits its own
				// messages to fit the MTU.
				oversized = true;
				let Some(room) = room(needed) else {
					self.gate.dtls(DtlsStep::Failed);
					return self.verdict().map(|()| None);
				};
				large = room;
				output = self.dtls.poll_output(&mut large);
			}
			match output {
				Output::Packet(packet) if !oversized => return Ok(Some(packet.len())),
				Output::Packet(_) => self.gate.dtls(DtlsStep::Failed),
				Output::Timeout(deadline) => {
					self.dtls_deadline = Some(deadline);
					self.dirty = false;
					self.gate.settle();
					if self.closing {
						self.gate.dtls(DtlsStep::Closed);
					}
				}
				Output::Connected => self.gate.dtls(DtlsStep::Finished),
				Output::PeerCert(certificate) => {
					let signaled = fingerprint(certificate) == self.remote_fingerprint;
					self.gate.dtls(DtlsStep::Certificate(signaled));
				}
				Output::KeyingMaterial(material, profile) => {
					// Without keys, `settle` fails the finished handshake.
					if let Ok((ours, theirs)) = srtp_keys(&material, profile, self.dtls.is_active()) {
						self.srtp = Some((SrtpSender::new(ours), SrtpReceiver::new(theirs, self.max_sources)));
						self.gate.dtls(DtlsStep::Keys);
					}
				}
				Output::CloseNotify => self.gate.dtls(DtlsStep::Closed),
				// Data channels are out of scope, and no SDP written here offers one.
				_ => {}
			}
			self.verdict()?;
		}
		Ok(None)
	}

	/// When to poll if nothing arrives first. `None` once failed.
	pub fn deadline(&self) -> Option<Duration> {
		self.verdict().ok()?;
		let selected = self.ice.selected(self.now).is_some();
		if self.reply.is_some() || (selected && self.dirty) {
			return Some(self.now);
		}
		let dtls = self
			.dtls_deadline
			.filter(|_| selected)
			.map(|at| self.clock.since_origin(at));
		self.ice.deadline().into_iter().chain(dtls).min()
	}

	/// Tell the peer goodbye. Poll until that fails with `Closed`. Media stops at once.
	pub fn close(&mut self) {
		if self.verdict().is_err() || self.closing {
			return;
		}
		self.closing = true;
		self.dirty = true;
		// Without a finished handshake there is nobody to tell.
		if self.dtls.close().is_err() || self.gate.state() != SessionState::Connected {
			self.gate.dtls(DtlsStep::Closed);
		}
	}

	/// The path and keys to send media with.
	fn sender(&mut self, now: Duration) -> Result<(Transmit, &mut SrtpSender), SessionError> {
		self.advance(now)?;
		let connected = self.gate.state() == SessionState::Connected && !self.closing;
		let (local, remote) = self.ice.selected(self.now).ok_or(Error::NotReady)?;
		let (sender, _) = self.srtp.as_mut().filter(|_| connected).ok_or(Error::NotReady)?;
		Ok((Transmit { local, remote, len: 0 }, sender))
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
		let (path, sender) = self.sender(now)?;
		let len = sender.send(ring, viewer, profile, extensions, out)?;
		Ok(len.map(|len| Transmit { len, ..path }))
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
		let (path, sender) = self.sender(now)?;
		let len = sender.retransmit(ring, viewer, sequence, profile, extensions, out)?;
		Ok(len.map(|len| Transmit { len, ..path }))
	}

	/// Write a packet that comes from no shared history.
	pub fn send_rtp(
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

	/// Write reports or feedback as one compound packet.
	pub fn send_rtcp(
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

#[cfg(test)]
mod test;
