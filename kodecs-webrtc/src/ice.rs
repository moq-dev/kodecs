//! Credentials, clocks and authentication around the proven agent and mux.
use crate::{
	Error,
	api::{self, Path, Verdict},
	stun::{Address, Binding, Class, StunMessage, hmac_sha1, write_stun},
};
pub use api::{IceMode, IceSession, IceState};
use std::{collections::HashMap, fmt, net::SocketAddr, num::NonZeroU32, panic::RefUnwindSafe, time::Duration};
use zeroize::{Zeroize, Zeroizing};

/// The most bytes a reply takes: a Binding Success to an IPv6 address.
pub(crate) const REPLY: usize = 76;

/// One side's ICE username fragment and password.
#[derive(Clone, PartialEq, Eq)]
pub struct IceCredentials {
	username_fragment: String,
	password: Zeroizing<String>,
}

impl fmt::Debug for IceCredentials {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("IceCredentials")
			.field("username_fragment", &self.username_fragment)
			.finish_non_exhaustive()
	}
}

fn encode(random: &[u8]) -> String {
	let (chunks, _) = random.as_chunks::<3>();
	// Growing would leave parts of a password behind.
	let mut text = String::with_capacity(4 * chunks.len());
	text.extend(chunks.iter().flat_map(|&bytes| api::ice_chars(bytes)).map(char::from));
	text
}

impl IceCredentials {
	/// What the peer signaled. RFC 8839 section 5.4 sets the lengths and the alphabet.
	pub fn new(username_fragment: &str, password: &str) -> Result<Self, Error> {
		let valid = |text: &str, least| {
			(least..=256).contains(&text.len())
				&& text
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
		};
		if !valid(username_fragment, 4) || !valid(password, 22) {
			return Err(Error::Credentials);
		}
		Ok(Self {
			username_fragment: username_fragment.into(),
			password: Zeroizing::new(password.into()),
		})
	}

	/// Encode 24 bytes from a cryptographic generator, fresh for each session.
	pub fn from_random(random: [u8; 24]) -> Self {
		let random = Zeroizing::new(random);
		Self {
			username_fragment: encode(&random[..6]),
			password: Zeroizing::new(encode(&random[6..])),
		}
	}

	pub fn username_fragment(&self) -> &str {
		&self.username_fragment
	}

	pub fn password(&self) -> &str {
		&self.password
	}
}

/// How to build an [`IceAgent`].
#[derive(Clone)]
#[non_exhaustive]
pub struct IceConfig {
	pub mode: IceMode,
	/// Host candidates that the caller's sockets receive on, most preferred first.
	pub locals: Vec<SocketAddr>,
	pub local: IceCredentials,
	pub remote: IceCredentials,
	secret: Zeroizing<[u8; 32]>,
	/// The agent's place in an [`IceMux`], so that answers find their way back.
	pub session: Option<IceSession>,
}

impl IceConfig {
	/// `secret` is 32 bytes from a cryptographic generator, fresh for each agent. Transaction IDs
	/// and the tie-breaker derive from it. The config wipes its copy when dropped, and any other
	/// is the caller's to wipe.
	pub fn new(
		mode: IceMode,
		locals: Vec<SocketAddr>,
		local: IceCredentials,
		remote: IceCredentials,
		mut secret: [u8; 32],
	) -> Self {
		let wiped = Zeroizing::new(secret);
		secret.zeroize();
		Self {
			mode,
			locals,
			local,
			remote,
			secret: wiped,
			session: None,
		}
	}
}

/// A datagram to send: the first `len` bytes of the caller's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transmit {
	pub local: SocketAddr,
	pub remote: SocketAddr,
	pub len: usize,
}

/// One session's connectivity checks and consent, without sockets or a clock.
///
/// Pass it every STUN datagram, call [`poll`](Self::poll) until it returns `None`, and again
/// at [`deadline`](Self::deadline) or after more input. `now` is monotonic time since any fixed
/// origin.
///
/// Media goes only to [`selected`](Self::selected), which the peer must have answered from
/// within 30 seconds (RFC 7675). A session that never connects fails after the same time, and
/// failure is final.
///
/// A lite agent checks no candidate the peer offered, but does check the source of each
/// authenticated request, at most twice. A signature says who sent a request and not from where, so
/// without this a peer could aim media at a third party.
pub struct IceAgent {
	core: api::Agent,
	local: IceCredentials,
	remote: IceCredentials,
	incoming: String,
	outgoing: String,
	secret: Zeroizing<[u8; 32]>,
	counter: u64,
	session: Option<IceSession>,
}

// The core is an opaque handle, which only `&mut self` changes, and it never panics.
impl RefUnwindSafe for IceAgent {}

impl fmt::Debug for IceAgent {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("IceAgent")
			.field("local", &self.local)
			.field("remote", &self.remote)
			.field("session", &self.session)
			.finish_non_exhaustive()
	}
}

fn millis(now: Duration) -> u64 {
	u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
}

fn path(local: SocketAddr, remote: SocketAddr) -> Result<Path, Error> {
	Ok(Path {
		local: local.try_into()?,
		remote: remote.try_into()?,
	})
}

/// Independent values from one HMAC block.
struct Random {
	transaction: [u8; 12],
	tie: u64,
	jitter: u16,
}

fn random(secret: &[u8], counter: u64) -> Random {
	let [a, b, c, d, e, f, g, h, i, j, k, l, rest @ ..] = hmac_sha1(secret, &counter.to_be_bytes());
	Random {
		transaction: [a, b, c, d, e, f, g, h, i, j, k, l],
		tie: u64::from_be_bytes(rest),
		jitter: u16::from_be_bytes([rest[0], rest[1]]),
	}
}

impl IceAgent {
	pub fn new(now: Duration, config: IceConfig) -> Result<Self, Error> {
		if config.locals.is_empty() {
			return Err(Error::Candidate);
		}
		let mut core = api::Agent::new(config.mode, random(&*config.secret, 0).tie, millis(now));
		for local in config.locals {
			core.add_local(local.try_into()?)?;
		}
		let (ours, theirs) = (&config.local.username_fragment, &config.remote.username_fragment);
		// RFC 5389 section 15.3 bounds the username that every check carries.
		if ours.len() + 1 + theirs.len() > 512 {
			return Err(Error::Credentials);
		}
		Ok(Self {
			core,
			incoming: format!("{ours}:{theirs}"),
			outgoing: format!("{theirs}:{ours}"),
			local: config.local,
			remote: config.remote,
			secret: config.secret,
			counter: 1,
			session: config.session,
		})
	}

	/// Check a candidate the peer offered. Fails with `Limit` past 100 pairs (RFC 8445 section
	/// 6.1.2.5). A lite agent ignores it, as does a connected one.
	pub fn add_remote(&mut self, remote: SocketAddr, priority: u32) -> Result<(), Error> {
		self.core.add_remote(remote.try_into()?, priority)
	}

	fn random(&mut self) -> Random {
		let random = random(&*self.secret, self.counter);
		self.counter += 1;
		random
	}

	/// Handle a STUN datagram that arrived at `local` from `remote`. If it returns a length, send
	/// that much of `out` back at once.
	///
	/// An error drops the datagram and changes nothing. Anyone can cause one, so it is no reason
	/// to end the session. `out` needs 76 bytes.
	pub fn handle(
		&mut self,
		now: Duration,
		local: SocketAddr,
		remote: SocketAddr,
		data: &[u8],
		out: &mut [u8],
	) -> Result<Option<usize>, Error> {
		let message = StunMessage::parse(data)?;
		let binding = message.binding;
		let path = path(local, remote)?;
		let now = millis(now);
		if binding.class == Class::Indication {
			return Ok(None);
		}
		if binding.class != Class::Request {
			message.verify(self.remote.password.as_bytes())?;
			if message.unsupported.is_some() {
				return Err(Error::Stun);
			}
			if let Some(code) = binding.error {
				let tie = self.random().tie;
				self.core.failure(now, path, binding.transaction, code, tie)?;
			} else {
				self.core.success(now, path, binding.transaction)?;
			}
			return Ok(None);
		}

		// Stay silent to strangers, which RFC 5389 would answer with 401. A reply only helps
		// them find the port or reflect off it.
		if message.username != Some(self.incoming.as_bytes()) {
			return Err(Error::Credentials);
		}
		message.verify(self.local.password.as_bytes())?;
		if out.len() < REPLY {
			return Err(Error::Short);
		}
		let refuse = |code| Binding {
			error: Some(code),
			..Binding::new(Class::Failure, binding.transaction)
		};
		let reply = if message.unsupported.is_some() {
			Binding {
				unknown: message.unsupported,
				..refuse(420)
			}
		} else if let Some(priority) = binding.priority {
			let verdict = self
				.core
				.request(now, path, priority, binding.role, binding.use_candidate)?;
			match verdict {
				Verdict::Success => Binding {
					mapped: Some(path.remote),
					..Binding::new(Class::Success, binding.transaction)
				},
				Verdict::Conflict => refuse(487),
			}
		} else {
			refuse(400)
		};
		write_stun(out, reply, &[], Some(self.local.password.as_bytes())).map(Some)
	}

	/// Write the next check that is due. Short `out` does not consume it. The
	/// longest username, 512 bytes, needs 592.
	pub fn poll(&mut self, now: Duration, out: &mut [u8]) -> Result<Option<Transmit>, Error> {
		let Some(probe) = self.core.next(millis(now)) else {
			return Ok(None);
		};
		let mut random = random(&*self.secret, self.counter);
		if let Some(session) = self.session {
			random.transaction[..4].copy_from_slice(&session.slot.to_be_bytes());
		}
		let transaction = probe.repeat.unwrap_or(random.transaction);
		let binding = Binding {
			priority: Some(probe.priority),
			role: Some(probe.role),
			use_candidate: probe.nominate,
			..Binding::new(Class::Request, transaction)
		};
		let len = write_stun(
			out,
			binding,
			self.outgoing.as_bytes(),
			Some(self.remote.password.as_bytes()),
		)?;
		self.counter += 1;
		self.core.sent(probe, transaction, random.jitter);
		Ok(Some(Transmit {
			local: probe.path.local.into(),
			remote: probe.path.remote.into(),
			len,
		}))
	}

	/// When to [`poll`](Self::poll) if nothing arrives first. `None` once failed.
	pub fn deadline(&self) -> Option<Duration> {
		self.core.deadline().map(Duration::from_millis)
	}

	pub fn state(&self, now: Duration) -> IceState {
		self.core.state(millis(now))
	}

	/// The local and remote address to send media between, while the peer consents.
	pub fn selected(&self, now: Duration) -> Option<(SocketAddr, SocketAddr)> {
		let path = self.core.selected(millis(now))?;
		Some((path.local.into(), path.remote.into()))
	}

	/// Whether the peer proved it receives at `remote`. Drop media and DTLS from anywhere else.
	pub fn proven(&self, now: Duration, local: SocketAddr, remote: SocketAddr) -> bool {
		path(local, remote).is_ok_and(|path| self.core.proven(millis(now), path))
	}
}

/// Finds the session for each datagram on a port that many share.
///
/// Memory is bounded by the session limit, with at most 16 addresses for each session.
pub struct IceMux {
	core: api::Mux,
	owners: HashMap<Address, u32>,
}

// As for `IceAgent`.
impl RefUnwindSafe for IceMux {}

impl IceMux {
	pub fn new(limit: NonZeroU32) -> Self {
		Self {
			core: api::Mux::new(limit.get()),
			owners: HashMap::new(),
		}
	}

	pub fn len(&self) -> usize {
		self.core.len()
	}

	pub fn is_empty(&self) -> bool {
		self.len() == 0
	}

	/// Add a session and mint its local credentials from 23 bytes of a cryptographic generator.
	/// Pass both to its [`IceConfig`]. Fails with `Limit` when full.
	pub fn insert(&mut self, random: [u8; 23]) -> Result<(IceSession, IceCredentials), Error> {
		let random = Zeroizing::new(random);
		let [a, b, c, d, e, password @ ..] = &*random;
		let session = self.core.insert([*a, *b, *c, *d, *e])?;
		let fragment = self.core.fragment(session).ok_or(Error::Session)?;
		let credentials = IceCredentials {
			username_fragment: fragment.map(char::from).iter().collect(),
			password: Zeroizing::new(encode(password)),
		};
		Ok((session, credentials))
	}

	/// Forget a session and its addresses. Returns whether it was still there.
	pub fn remove(&mut self, session: IceSession) -> bool {
		let Some(freed) = self.core.remove(session) else {
			return false;
		};
		for address in freed.into_iter().flatten() {
			self.owners.remove(&address);
		}
		true
	}

	/// The session a datagram from `remote` is for. This only routes, so authenticate it next.
	pub fn route(&self, remote: SocketAddr, data: &[u8]) -> Option<IceSession> {
		// RFC 7983: STUN alone starts with 0 to 3.
		if data.first().is_some_and(|&first| first <= 3) {
			let message = StunMessage::parse(data).ok()?;
			match message.binding.class {
				Class::Request => {
					let ours = message.username?.split(|&b| b == b':').next()?;
					return self.core.by_fragment(ours);
				}
				Class::Success | Class::Failure => {
					return self.core.by_transaction(message.binding.transaction);
				}
				Class::Indication => {}
			}
		}
		let &slot = self.owners.get(&remote.try_into().ok()?)?;
		self.core.place(slot)
	}

	/// Route `remote` to the agent's session from now on, if it may. Call this after the agent
	/// accepted a datagram from there, and route DTLS and media by the result.
	///
	/// An address that no live session holds goes to the first that hears from it. Any other goes
	/// to the last session whose peer proved it is there. Returns whether the agent's has it.
	pub fn learn(
		&mut self,
		now: Duration,
		agent: &IceAgent,
		local: SocketAddr,
		remote: SocketAddr,
	) -> Result<bool, Error> {
		let session = agent.session.ok_or(Error::Session)?;
		let address = remote.try_into()?;
		self.owners.try_reserve(1).map_err(|_| Error::Allocation)?;
		let owner = self.owners.get(&address).copied();
		let learned = self
			.core
			.learn(session, address, agent.proven(now, local, remote), owner)?;
		if let Some(evicted) = learned.evicted {
			self.owners.remove(&evicted);
		}
		if learned.taken {
			self.owners.insert(address, session.slot);
		}
		Ok(learned.taken)
	}
}
