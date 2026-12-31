//! Stateful fuzz target bodies for the ICE agent and the mux. The input is a list of events, and a
//! simple model says what each may do.
use super::Events;
use kodecs_webrtc::{
	Binding, Class, Error, IceAgent, IceConfig, IceCredentials, IceMode, IceMux, IceSession, IceState, Role,
	StunMessage, write_stun,
};
use std::{
	collections::{BTreeMap, HashMap},
	net::SocketAddr,
	num::NonZeroU32,
	time::Duration,
};

const LOCAL: [u8; 4] = [192, 0, 2, 1];

fn local(index: u8) -> SocketAddr {
	(LOCAL, 3478 + u16::from(index)).into()
}

fn remote(index: u8) -> SocketAddr {
	([198, 51, 100, 7], 1000 + u16::from(index)).into()
}

fn credentials(seed: u8) -> IceCredentials {
	IceCredentials::from_random([seed; 24])
}

/// An authentic message from the peer.
fn sign(binding: Binding, username: &str, password: &str) -> Vec<u8> {
	let mut out = [0; 700];
	let len = write_stun(&mut out, binding, username.as_bytes(), Some(password.as_bytes())).unwrap();
	out[..len].to_vec()
}

/// An agent whose peer holds the password but follows no rules. Returns whether it ever connected.
pub fn webrtc_ice(data: &[u8]) -> bool {
	let mut events = Events(data);
	let mode = [IceMode::Lite, IceMode::Controlling, IceMode::Controlled][usize::from(events.byte() % 3)];
	let (ours, theirs) = (credentials(1), credentials(2));
	let username = format!("{}:{}", ours.username_fragment(), theirs.username_fragment());
	let locals = vec![local(0), local(1)];
	let config = IceConfig::new(mode, locals, ours.clone(), theirs.clone(), [3; 32]);
	let mut now = Duration::ZERO;
	let mut agent = IceAgent::new(now, config).unwrap();
	// The latest checks the agent sent.
	let mut checks: Vec<(SocketAddr, SocketAddr, [u8; 12])> = vec![];
	// What each path may still be sent before the peer is heard from there again.
	let mut credit: HashMap<(SocketAddr, SocketAddr), u32> = HashMap::new();
	let mut connected = false;
	let mut failed = false;
	while !events.0.is_empty() {
		let mut out = [0; 700];
		let kind = events.byte();
		let path = (local(kind >> 7), remote(events.byte()));
		match kind % 7 {
			0 => now += Duration::from_millis(u64::from(events.byte()) * 8),
			1 => {
				let _ = agent.add_remote(path.1, 1);
			}
			2 => {
				let flags = events.byte();
				let role = match flags >> 1 & 3 {
					0 => None,
					1 => Some(Role::Controlled(u64::MAX * u64::from(flags >> 3 & 1))),
					_ => Some(Role::Controlling(u64::MAX * u64::from(flags >> 3 & 1))),
				};
				let binding = Binding {
					priority: Some(1),
					role,
					use_candidate: flags & 1 == 1,
					..Binding::new(Class::Request, [9; 12])
				};
				let request = sign(binding, &username, ours.password());
				if let Ok(Some(len)) = agent.handle(now, path.0, path.1, &request, &mut out) {
					let reply = StunMessage::parse(&out[..len]).unwrap();
					reply.verify(ours.password().as_bytes()).unwrap();
					if reply.binding.class == Class::Success {
						credit.insert(path, 2);
					}
				}
			}
			3 | 4 => {
				// Answer a check, whether from its path or another.
				let index = usize::from(events.byte());
				let Some(&(to, from, transaction)) = checks.get(index % checks.len().max(1)) else {
					continue;
				};
				let (to, from) = if index & 0x80 == 0 { (to, from) } else { path };
				let binding = if kind % 7 == 3 {
					Binding {
						mapped: Some(to.try_into().unwrap()),
						..Binding::new(Class::Success, transaction)
					}
				} else {
					Binding {
						error: Some([400, 403, 487, 500][index / 8 % 4]),
						..Binding::new(Class::Failure, transaction)
					}
				};
				let answer = sign(binding, "", theirs.password());
				let reply = agent.handle(now, to, from, &answer, &mut out);
				assert!(!matches!(reply, Ok(Some(_))), "an answer gets no answer");
			}
			5 => {
				// Without the password, nothing is ever answered.
				let len = usize::from(events.byte());
				assert!(!matches!(
					agent.handle(now, path.0, path.1, events.take(len), &mut out),
					Ok(Some(_))
				));
			}
			_ => {
				let selected = agent.selected(now);
				while let Some(sent) = agent.poll(now, &mut out).unwrap() {
					let check = StunMessage::parse(&out[..sent.len]).unwrap();
					check.verify(theirs.password().as_bytes()).unwrap();
					let path = (sent.local, sent.remote);
					if mode == IceMode::Lite && selected != Some(path) {
						let left = credit.get_mut(&path).expect("a lite agent answers and never starts");
						*left = left.checked_sub(1).expect("two checks for each request");
					}
					checks.insert(0, (sent.local, sent.remote, check.binding.transaction));
					checks.truncate(16);
				}
			}
		}
		let state = agent.state(now);
		assert!(!failed || state == IceState::Failed, "failure is final");
		failed = state == IceState::Failed;
		let selected = agent.selected(now);
		assert_eq!(selected.is_some(), state == IceState::Connected);
		if let Some((local, remote)) = selected {
			assert!(
				agent.proven(now, local, remote),
				"media only goes where the peer proved it is"
			);
			connected = true;
		}
	}
	connected
}

/// The model's side of one session.
struct Entry {
	ours: IceCredentials,
	agent: IceAgent,
	/// The addresses that route here, latest first, and whether the peer proved it is there.
	held: Vec<(SocketAddr, bool)>,
}

impl Entry {
	fn prove(&mut self, from: SocketAddr) {
		let username = format!(
			"{}:{}",
			self.ours.username_fragment(),
			credentials(2).username_fragment()
		);
		let binding = Binding {
			priority: Some(1),
			role: Some(Role::Controlling(1)),
			..Binding::new(Class::Request, [9; 12])
		};
		let request = sign(binding, &username, self.ours.password());
		let mut out = [0; 700];
		let reply = self.agent.handle(Duration::ZERO, local(0), from, &request, &mut out);
		assert!(matches!(reply, Ok(Some(_))));
		while let Some(sent) = self.agent.poll(Duration::ZERO, &mut out).unwrap() {
			let id = StunMessage::parse(&out[..sent.len]).unwrap().binding.transaction;
			let answer = sign(Binding::new(Class::Success, id), "", credentials(2).password());
			let _ = self
				.agent
				.handle(Duration::ZERO, local(0), sent.remote, &answer, &mut out);
		}
	}
}

/// Sessions that come, go, prove addresses and take them over. Returns whether one ever took an
/// address from another.
pub fn webrtc_mux(data: &[u8]) -> bool {
	const LIMIT: usize = 4;
	const HELD: usize = 16;
	let mut events = Events(data);
	let mut mux = IceMux::new(NonZeroU32::new(LIMIT as u32).unwrap());
	let mut live: BTreeMap<(u32, u64), (IceSession, Entry)> = BTreeMap::new();
	let mut gone: Vec<(IceSession, Entry)> = vec![];
	let mut minted = 0u32;
	let mut moved = false;
	while !events.0.is_empty() {
		let kind = events.byte();
		// More than one session holds.
		let from = remote(events.byte() % 24);
		let pick = usize::from(kind >> 3);
		let key = live.keys().nth(pick % live.len().max(1)).copied();
		match (kind % 6, key) {
			(0, _) => {
				// Each session's bytes are its own, as a generator's are.
				let mut random = [0; 23];
				random[..4].copy_from_slice(&minted.to_be_bytes());
				minted += 1;
				match mux.insert(random) {
					Ok((session, ours)) => {
						let mut config =
							IceConfig::new(IceMode::Lite, vec![local(0)], ours.clone(), credentials(2), [3; 32]);
						config.session = Some(session);
						let agent = IceAgent::new(Duration::ZERO, config).unwrap();
						assert!(live.len() < LIMIT);
						assert!(!gone.iter().any(|(old, _)| *old == session), "no session comes back");
						let held = vec![];
						let entry = (session, Entry { ours, agent, held });
						assert!(live.insert((session.slot, session.generation), entry).is_none());
					}
					Err(error) => assert_eq!((error, live.len()), (Error::Limit, LIMIT)),
				}
			}
			(1, Some(key)) => {
				let (session, entry) = live.remove(&key).unwrap();
				assert!(mux.remove(session));
				gone.insert(0, (session, entry));
				gone.truncate(8);
			}
			(2, Some(key)) => {
				let (_, entry) = &live[&key];
				let mut proven = entry.agent.proven(Duration::ZERO, local(0), from);
				let learned = mux.learn(Duration::ZERO, &entry.agent, local(0), from);
				// An address that another session holds takes proof.
				let owner = live
					.iter()
					.find(|(_, (_, entry))| entry.held.iter().any(|hold| hold.0 == from))
					.map(|(&owner, _)| owner);
				let other = owner.filter(|&owner| owner != key);
				assert_eq!(learned, Ok(other.is_none() || proven));
				if learned == Ok(true) {
					if let Some(other) = other {
						live.get_mut(&other).unwrap().1.held.retain(|hold| hold.0 != from);
						moved = true;
					}
					let held = &mut live.get_mut(&key).unwrap().1.held;
					proven |= held.contains(&(from, true));
					held.retain(|hold| hold.0 != from);
					if held.len() == HELD {
						// The oldest that proved nothing goes first.
						held.remove(held.iter().rposition(|hold| !hold.1).unwrap_or(HELD - 1));
					}
					held.insert(0, (from, proven));
				}
			}
			(3, Some(key)) => live.get_mut(&key).unwrap().1.prove(from),
			(4, _) => {
				let len = usize::from(events.byte());
				let _ = mux.route(from, events.take(len));
			}
			_ => {
				if let Some((session, entry)) = gone.get(pick % gone.len().max(1)) {
					assert!(!mux.remove(*session));
					let learned = mux.learn(Duration::ZERO, &entry.agent, local(0), from);
					assert_eq!(learned, Err(Error::Session));
				}
			}
		}
		assert_eq!(mux.len(), live.len());
		for address in (0..24).map(remote) {
			let owner = live
				.values()
				.find(|(_, entry)| entry.held.iter().any(|hold| hold.0 == address));
			assert_eq!(mux.route(address, &[0x80]), owner.map(|(session, _)| *session));
		}
		for (session, entry) in live.values() {
			assert_eq!(mux.route(from, &request(&entry.ours)), Some(*session));
		}
		for (_, entry) in &gone {
			assert_eq!(mux.route(from, &request(&entry.ours)), None);
		}
	}
	moved
}

fn request(ours: &IceCredentials) -> Vec<u8> {
	let username = format!("{}:peer", ours.username_fragment());
	sign(Binding::new(Class::Request, [9; 12]), &username, "password")
}
