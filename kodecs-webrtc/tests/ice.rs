//! Agents over a virtual network, hostile peers, and exhaustive models of the lite agent, a full
//! pair and the mux.
#![forbid(unsafe_code)]
use klaw::{Disabled, History, ReplayCx};
use kodecs_webrtc::*;
use std::{collections::BTreeMap, net::SocketAddr, num::NonZeroU32, time::Duration};

const SERVER: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)), 3478);

fn client(port: u16) -> SocketAddr {
	([198, 51, 100, 7], port).into()
}

const fn ms(n: u64) -> Duration {
	Duration::from_millis(n)
}

fn credentials(seed: u8) -> IceCredentials {
	IceCredentials::from_random([seed; 24])
}

fn agent(mode: IceMode, locals: &[SocketAddr], ours: u8, theirs: u8) -> IceAgent {
	let config = IceConfig::new(
		mode,
		locals.to_vec(),
		credentials(ours),
		credentials(theirs),
		[ours; 32],
	);
	IceAgent::new(ms(0), config).unwrap()
}

/// A Binding Request signed by the peer of `ours`.
fn request(ours: u8, theirs: u8, role: Option<Role>, nominate: bool) -> Vec<u8> {
	let binding = Binding {
		priority: Some(1),
		role,
		use_candidate: nominate,
		..Binding::new(Class::Request, [9; 12])
	};
	let (a, b) = (credentials(ours), credentials(theirs));
	let username = format!("{}:{}", a.username_fragment(), b.username_fragment());
	sign(binding, username.as_bytes(), a.password())
}

fn sign(binding: Binding, username: &[u8], password: &str) -> Vec<u8> {
	let mut out = [0; 700];
	let len = write_stun(&mut out, binding, username, Some(password.as_bytes())).unwrap();
	out[..len].to_vec()
}

const CONTROLLING: Option<Role> = Some(Role::Controlling(7));

/// The answer that `peer` gives to a check.
fn answer(peer: u8, check: &[u8], error: Option<u16>) -> Vec<u8> {
	let id = StunMessage::parse(check).unwrap().binding.transaction;
	let class = if error.is_some() {
		Class::Failure
	} else {
		Class::Success
	};
	let binding = Binding {
		error,
		mapped: error.is_none().then(|| SERVER.try_into().unwrap()),
		..Binding::new(class, id)
	};
	sign(binding, &[], credentials(peer).password())
}

fn poll(agent: &mut IceAgent, now: Duration) -> Option<(Transmit, Vec<u8>)> {
	let mut out = [0; 700];
	let sent = agent.poll(now, &mut out).unwrap()?;
	Some((sent, out[..sent.len].to_vec()))
}

fn handle(agent: &mut IceAgent, now: Duration, remote: SocketAddr, data: &[u8]) -> Result<Option<Vec<u8>>, Error> {
	let mut out = [0; 76];
	Ok(agent
		.handle(now, SERVER, remote, data, &mut out)?
		.map(|len| out[..len].to_vec()))
}

type Datagram = (usize, SocketAddr, SocketAddr, Vec<u8>);

/// Two agents, and datagrams between them in order of arrival.
struct Net {
	now: Duration,
	agents: [IceAgent; 2],
	/// By arrival: the agent it is for, its address there, the sender's, and the contents.
	flight: BTreeMap<(Duration, u64), Datagram>,
	count: u64,
	delay: Duration,
	/// Whether to lose the datagram with this number, from this agent, between these addresses.
	lose: fn(u64, usize, SocketAddr, SocketAddr) -> bool,
	checks: [u32; 2],
}

impl Net {
	fn new(agents: [IceAgent; 2], delay: Duration) -> Self {
		Self {
			now: ms(0),
			agents,
			flight: BTreeMap::new(),
			count: 0,
			delay,
			lose: |_, _, _, _| false,
			checks: [0; 2],
		}
	}

	fn send(&mut self, from: usize, src: SocketAddr, dst: SocketAddr, data: Vec<u8>) {
		self.count += 1;
		if !(self.lose)(self.count, from, src, dst) {
			self.flight
				.insert((self.now + self.delay, self.count), (1 - from, dst, src, data));
		}
	}

	/// Run until `end`, waking only for arrivals and at deadlines.
	fn run(&mut self, end: Duration) {
		loop {
			for i in 0..2 {
				while let Some((sent, data)) = poll(&mut self.agents[i], self.now) {
					self.checks[i] += 1;
					self.send(i, sent.local, sent.remote, data);
				}
			}
			let deadline = self.agents.iter().filter_map(IceAgent::deadline).min();
			assert!(deadline.is_none_or(|at| at > self.now), "a deadline did nothing");
			let arrival = self.flight.keys().next().map(|key| key.0);
			let Some(next) = deadline.into_iter().chain(arrival).min().filter(|&at| at <= end) else {
				self.now = end;
				return;
			};
			self.now = next;
			while let Some(entry) = self.flight.first_entry().filter(|e| e.key().0 <= next) {
				let (to, local, remote, data) = entry.remove();
				let mut out = [0; 76];
				if let Ok(Some(len)) = self.agents[to].handle(next, local, remote, &data, &mut out) {
					self.send(to, local, remote, out[..len].to_vec());
				}
			}
		}
	}

	fn connected(&self) -> bool {
		let [a, b] = self.agents.each_ref().map(|agent| agent.selected(self.now));
		assert!(a.is_none() || b.is_none() || a == b.map(|(l, r)| (r, l)), "{a:?} {b:?}");
		a.is_some() && b.is_some()
	}
}

fn whip(delay: Duration) -> Net {
	let mut peer = agent(IceMode::Controlling, &[client(1)], 1, 2);
	peer.add_remote(SERVER, 100).unwrap();
	Net::new([peer, agent(IceMode::Lite, &[SERVER], 2, 1)], delay)
}

#[test]
fn lite_server_connects_and_keeps_consent() {
	for delay in [0, 10, 150, 700] {
		let mut net = whip(ms(delay));
		// A check, its answer and the nomination, plus retransmissions once a round trip exceeds 500 ms.
		net.run(ms(delay * 6 + 60));
		assert!(net.connected(), "{delay} ms");
		assert_eq!(net.agents[1].selected(net.now), Some((SERVER, client(1))));
		net.run(ms(300_000));
		assert!(net.connected(), "{delay} ms");
		// RFC 7675: one consent check each 4 to 6 seconds.
		for checks in net.checks {
			assert!((50..=90).contains(&checks), "{checks}");
		}
	}
}

#[test]
fn loss_delays_but_does_not_prevent() {
	for seed in 0..200 {
		let mut net = whip(ms(20));
		// One datagram in five, differently for each seed.
		net.lose = |n, _, _, _| n.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) % 5 == 0;
		net.count = seed * 1000;
		while !net.connected() {
			assert!(net.now < ms(29_000), "seed {seed}");
			let next = net.now + ms(100);
			net.run(next);
		}
	}
}

#[test]
fn consent_expires() {
	let mut net = whip(ms(10));
	net.run(ms(20_000));
	assert!(net.connected());
	net.lose = |_, _, _, _| true;
	net.run(ms(51_000));
	for agent in &mut net.agents {
		assert_eq!(agent.state(net.now), IceState::Failed);
		assert_eq!(agent.selected(net.now), None);
		assert_eq!(agent.deadline(), None);
		assert!(poll(agent, net.now).is_none());
	}
	assert!(!net.agents[1].proven(net.now, SERVER, client(1)));

	// Even without a poll, nothing goes out once consent ran out.
	let mut net = whip(ms(0));
	net.run(ms(1000));
	let agent = &net.agents[0];
	assert!(agent.selected(ms(29_000)).is_some());
	assert!(agent.selected(ms(31_100)).is_none());
}

#[test]
fn unanswered_sessions_fail() {
	let mut net = whip(ms(10));
	net.lose = |_, _, _, _| true;
	net.run(ms(29_999));
	assert_eq!(net.agents[0].state(net.now), IceState::Checking);
	// RFC 5389 section 7.2.1 sends each request at most 7 times.
	assert_eq!(net.checks, [6, 0]);
	net.run(ms(30_000));
	assert_eq!(net.agents.each_ref().map(|a| a.state(net.now)), [IceState::Failed; 2]);
}

/// Both roles assigned alike, so the tie-breakers decide (RFC 8445 section 7.3.1.1).
#[test]
fn role_conflicts_resolve() {
	for mode in [IceMode::Controlling, IceMode::Controlled] {
		for (a, b) in [(1, 2), (2, 1), (3, 4)] {
			let mut left = agent(mode, &[client(1)], a, b);
			let mut right = agent(mode, &[SERVER], b, a);
			left.add_remote(SERVER, 100).unwrap();
			right.add_remote(client(1), 100).unwrap();
			let mut net = Net::new([left, right], ms(30));
			net.run(ms(5000));
			assert!(net.connected(), "{mode:?} {a}");
		}
	}
	// A lite agent never gives way, so its peer has to.
	let mut left = agent(IceMode::Controlled, &[client(1)], 1, 2);
	left.add_remote(SERVER, 100).unwrap();
	let mut net = Net::new([left, agent(IceMode::Lite, &[SERVER], 2, 1)], ms(30));
	net.run(ms(5000));
	assert!(net.connected());
}

#[test]
fn best_working_pair_wins() {
	let locals = [client(1), client(2), client(3)];
	let mut peer = agent(IceMode::Controlling, &locals, 1, 2);
	peer.add_remote(SERVER, 100).unwrap();
	let mut net = Net::new([peer, agent(IceMode::Lite, &[SERVER], 2, 1)], ms(40));
	net.run(ms(2000));
	assert_eq!(net.agents[0].selected(net.now), Some((client(1), SERVER)));

	// The preferred path is dead, which costs little more than one retransmission's time.
	let mut peer = agent(IceMode::Controlling, &locals, 1, 2);
	peer.add_remote(SERVER, 100).unwrap();
	let mut net = Net::new([peer, agent(IceMode::Lite, &[SERVER], 2, 1)], ms(40));
	net.lose = |_, _, src, dst| src == client(1) || dst == client(1);
	net.run(ms(1000));
	assert!(net.connected());
	assert_eq!(net.agents[0].selected(net.now), Some((client(2), SERVER)));
}

/// Prove `port` to a lite agent and nominate it.
fn connect(agent: &mut IceAgent, now: Duration, port: u16) {
	assert!(
		handle(agent, now, client(port), &request(2, 1, CONTROLLING, true))
			.unwrap()
			.is_some()
	);
	let (_, check) = std::iter::from_fn(|| poll(agent, now))
		.find(|(sent, _)| sent.remote == client(port))
		.unwrap();
	assert_eq!(handle(agent, now, client(port), &answer(1, &check, None)), Ok(None));
	assert_eq!(agent.selected(now), Some((SERVER, client(port))));
}

/// The peer moves to a pair whose check was still unanswered when another pair won.
#[test]
fn controlled_agent_follows_to_an_abandoned_pair() {
	let mut agent = agent(IceMode::Controlled, &[SERVER], 2, 1);
	agent.add_remote(client(1), 200).unwrap();
	agent.add_remote(client(2), 100).unwrap();
	let nominate = request(2, 1, CONTROLLING, true);
	let (first, check) = poll(&mut agent, ms(0)).unwrap();
	let (second, _) = poll(&mut agent, ms(50)).unwrap();
	assert_eq!((first.remote, second.remote), (client(1), client(2)));
	handle(&mut agent, ms(60), client(1), &answer(1, &check, None)).unwrap();
	handle(&mut agent, ms(60), client(1), &nominate).unwrap();
	assert_eq!(agent.selected(ms(60)), Some((SERVER, client(1))));

	handle(&mut agent, ms(1000), client(2), &nominate).unwrap();
	let (sent, check) = poll(&mut agent, ms(1000)).unwrap();
	assert_eq!(sent.remote, client(2));
	// Asking again does not replace the check in flight.
	handle(&mut agent, ms(1010), client(2), &nominate).unwrap();
	handle(&mut agent, ms(1020), client(2), &answer(1, &check, None)).unwrap();
	assert_eq!(agent.selected(ms(1020)), Some((SERVER, client(2))));
}

/// A request shows the path opened, so the next check does not wait out its backoff.
#[test]
fn requests_hurry_a_backed_off_check() {
	let mut agent = agent(IceMode::Controlled, &[SERVER], 2, 1);
	agent.add_remote(client(1), 100).unwrap();
	for at in [0, 500, 1500, 3500, 7500] {
		assert!(poll(&mut agent, ms(at)).is_some());
	}
	assert_eq!(agent.deadline(), Some(ms(15_500)));
	for at in [8000, 8400] {
		handle(&mut agent, ms(at), client(1), &request(2, 1, CONTROLLING, false)).unwrap();
		assert_eq!(agent.deadline(), Some(ms(8500)), "asking again does not put it off");
	}
	assert!(poll(&mut agent, ms(8500)).is_some());
}

#[test]
fn username_length_is_bounded() {
	let long = |c: &str, len| IceCredentials::new(&c.repeat(len), &"p".repeat(22)).unwrap();
	let new = |ours, theirs| {
		IceAgent::new(
			ms(0),
			IceConfig::new(
				IceMode::Controlling,
				vec![SERVER],
				long("a", ours),
				long("b", theirs),
				[1; 32],
			),
		)
	};
	assert_eq!(new(256, 256).err(), Some(Error::Credentials));
	let mut agent = new(256, 255).unwrap();
	agent.add_remote(client(1), 100).unwrap();
	// A nomination adds 4 bytes.
	assert_eq!(agent.poll(ms(0), &mut [0; 587]), Err(Error::Short));
	assert_eq!(agent.poll(ms(0), &mut [0; 588]).unwrap().unwrap().len, 588);
}

/// A peer that signs requests from someone else's address gets it a few checks, none larger than
/// a request, and no media.
#[test]
fn signed_requests_cannot_aim_media() {
	let mut agent = agent(IceMode::Lite, &[SERVER], 2, 1);
	connect(&mut agent, ms(0), 1);
	let victim = client(666);
	let spoofed = request(2, 1, CONTROLLING, true);
	let mut checks = 0;
	for i in 0..100 {
		handle(&mut agent, ms(i * 10), victim, &spoofed).unwrap();
		while let Some((sent, data)) = poll(&mut agent, ms(i * 10)) {
			assert_eq!(sent.remote, victim);
			assert!(data.len() <= spoofed.len());
			checks += 1;
		}
	}
	assert_eq!(checks, 2, "one for each 500 ms");
	assert!(!agent.proven(ms(1000), SERVER, victim));
	assert_eq!(agent.selected(ms(1000)), Some((SERVER, client(1))));

	// The victim's address proves nothing with an answer from elsewhere, or a forged one.
	handle(&mut agent, ms(2000), victim, &spoofed).unwrap();
	let (_, check) = poll(&mut agent, ms(2000)).unwrap();
	let good = answer(1, &check, None);
	assert_eq!(
		handle(&mut agent, ms(2000), client(667), &good),
		Err(Error::Transaction)
	);
	assert_eq!(
		handle(&mut agent, ms(2000), victim, &answer(3, &check, None)),
		Err(Error::Integrity)
	);
	assert_eq!(agent.selected(ms(2000)), Some((SERVER, client(1))));
	assert_eq!(handle(&mut agent, ms(2000), victim, &good), Ok(None));
	assert_eq!(
		agent.selected(ms(2000)),
		Some((SERVER, victim)),
		"then it was the peer after all"
	);
	assert_eq!(
		handle(&mut agent, ms(2000), victim, &good),
		Err(Error::Transaction),
		"answers count once"
	);
}

/// A session outlives any number of addresses, and memory does not grow with them.
#[test]
fn address_floods_keep_the_selected_pair() {
	let mut agent = agent(IceMode::Lite, &[SERVER], 2, 1);
	connect(&mut agent, ms(0), 1);
	let spoofed = request(2, 1, CONTROLLING, true);
	for port in 1000..3000 {
		handle(&mut agent, ms(10), client(port), &spoofed).unwrap();
	}
	let mut checks = 0;
	while poll(&mut agent, ms(10)).is_some() {
		checks += 1;
	}
	assert_eq!(checks, 99, "100 pairs, one of them selected");
	assert_eq!(agent.selected(ms(10)), Some((SERVER, client(1))));
	connect(&mut agent, ms(600), 2);
}

#[test]
fn rejected_datagrams_change_nothing() {
	let mut agent = agent(IceMode::Lite, &[SERVER], 2, 1);
	let good = request(2, 1, CONTROLLING, true);
	let now = ms(0);
	let wrong = credentials(2);
	let cases = [
		(request(3, 1, CONTROLLING, true), Error::Credentials),
		(request(2, 3, CONTROLLING, true), Error::Credentials),
		(
			sign(Binding::new(Class::Request, [1; 12]), b"", wrong.password()),
			Error::Credentials,
		),
		(answer(1, &good, None), Error::Transaction),
		(vec![], Error::Short),
		(good[..good.len() - 1].to_vec(), Error::Stun),
	];
	for (data, error) in cases {
		assert_eq!(handle(&mut agent, now, client(1), &data), Err(error));
	}
	assert_eq!(
		handle(&mut agent, now, ([0, 0, 0, 0], 1).into(), &good),
		Err(Error::Candidate)
	);
	let mut out = [0; 76];
	assert_eq!(
		agent.handle(now, client(9), client(1), &good, &mut out),
		Err(Error::Candidate)
	);
	assert_eq!(
		agent.handle(now, SERVER, client(1), &good, &mut out[..75]),
		Err(Error::Short)
	);
	assert!(poll(&mut agent, now).is_none(), "nothing asked for a check");

	// Requests it can authenticate but not serve get a signed error.
	let refuse = |agent: &mut IceAgent, data: &[u8]| {
		let reply = handle(agent, now, client(1), data).unwrap().unwrap();
		let m = StunMessage::parse(&reply).unwrap();
		m.verify(credentials(2).password().as_bytes()).unwrap();
		m.binding.error
	};
	assert_eq!(
		refuse(&mut agent, &request(2, 1, Some(Role::Controlled(1)), false)),
		Some(487)
	);
	let username = format!(
		"{}:{}",
		credentials(2).username_fragment(),
		credentials(1).username_fragment()
	);
	let bare = sign(
		Binding::new(Class::Request, [1; 12]),
		username.as_bytes(),
		credentials(2).password(),
	);
	assert_eq!(refuse(&mut agent, &bare), Some(400));
	assert!(poll(&mut agent, now).is_none());

	// Short output leaves the check due.
	handle(&mut agent, now, client(1), &good).unwrap();
	assert_eq!(agent.poll(now, &mut [0; 40]), Err(Error::Short));
	assert!(poll(&mut agent, now).is_some());
}

#[test]
fn revoked_consent_ends_the_session() {
	let mut agent = agent(IceMode::Lite, &[SERVER], 2, 1);
	connect(&mut agent, ms(0), 1);
	let (_, check) = poll(&mut agent, ms(5000)).unwrap();
	handle(&mut agent, ms(5000), client(1), &answer(1, &check, Some(500))).unwrap();
	assert_eq!(agent.state(ms(5000)), IceState::Connected);
	let (_, check) = poll(&mut agent, ms(11_000)).unwrap();
	handle(&mut agent, ms(11_000), client(1), &answer(1, &check, Some(403))).unwrap();
	assert_eq!(agent.state(ms(11_000)), IceState::Failed);
}

#[test]
fn candidates_are_bounded() {
	let mut full = agent(IceMode::Controlling, &[client(1), client(2)], 1, 2);
	for port in 1..=50 {
		full.add_remote(([192, 0, 2, 9], port).into(), 1).unwrap();
	}
	assert_eq!(full.add_remote(([192, 0, 2, 9], 51).into(), 1), Err(Error::Limit));
	full.add_remote(([192, 0, 2, 9], 50).into(), 1).unwrap();
	// Another family pairs with nothing.
	full.add_remote("[2001:db8::1]:9".parse().unwrap(), 1).unwrap();
	assert_eq!(
		full.add_remote("[fe80::1]:9".parse().unwrap(), 1),
		Err(Error::Candidate)
	);

	let mut lite = agent(IceMode::Lite, &[SERVER], 2, 1);
	lite.add_remote(client(1), 1).unwrap();
	assert!(poll(&mut lite, ms(0)).is_none(), "a lite agent contacts nobody first");
	assert_eq!(
		IceCredentials::new("abc", "0123456789012345678901"),
		Err(Error::Credentials)
	);
	assert_eq!(
		IceCredentials::new("abcd", "012345678901234567890"),
		Err(Error::Credentials)
	);
	assert_eq!(
		IceCredentials::new("ab:d", "0123456789012345678901"),
		Err(Error::Credentials)
	);
	assert!(!format!("{:?}", credentials(1)).contains(credentials(1).password()));
}

/// What a peer, or someone posing as it, can do to a lite server from two addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Request(usize, bool),
	/// Answer the latest check there, from there, or the first one ever sent there.
	Answer(usize),
	Replay(usize),
	Wait,
}

/// The rules, without pairs, phases or timers: who proved what when, and whom the peer chose.
#[derive(Debug)]
struct Rules {
	now: u64,
	proven: [Option<u64>; 2],
	chosen: [bool; 2],
	selected: Option<usize>,
	failed: bool,
	/// Unanswered checks: where, when and what.
	checks: Vec<(usize, u64, Vec<u8>)>,
	requests: usize,
	sent: usize,
	moved: bool,
}

impl Rules {
	fn live(&self, at: Option<u64>) -> bool {
		at.is_some_and(|at| self.now < at + 30_000)
	}

	fn select(&mut self, i: usize) {
		self.moved |= self.selected.is_some();
		self.selected = Some(i);
		self.chosen[1 - i] = false;
	}
}

struct Lite;

impl History for Lite {
	type Event = Event;
	type Observation = Rules;

	fn events(&self, _: &[Event], _: &Rules, out: &mut Vec<Event>) {
		for i in 0..2 {
			out.extend([
				Event::Request(i, false),
				Event::Request(i, true),
				Event::Answer(i),
				Event::Replay(i),
			]);
		}
		out.push(Event::Wait);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Rules, Disabled> {
		let mut agent = agent(IceMode::Lite, &[SERVER], 2, 1);
		let mut r = Rules {
			now: 0,
			proven: [None; 2],
			chosen: [false; 2],
			selected: None,
			failed: false,
			checks: vec![],
			requests: 0,
			sent: 0,
			moved: false,
		};
		for &event in history {
			let now = ms(r.now);
			match event {
				Event::Request(i, nominate) => {
					let result = handle(
						&mut agent,
						now,
						client(i as u16 + 1),
						&request(2, 1, CONTROLLING, nominate),
					);
					cx.require(result.is_ok() == !r.failed, "requests are answered until the end");
					r.requests += 1;
					if !r.failed && r.selected != Some(i) {
						r.chosen[i] |= nominate;
						if r.chosen[i] && r.live(r.proven[i]) {
							r.select(i);
						}
					}
				}
				Event::Answer(i) | Event::Replay(i) => {
					let mut mine = (0..r.checks.len()).filter(|&n| r.checks[n].0 == i);
					let at = if matches!(event, Event::Answer(_)) {
						mine.next_back()
					} else {
						mine.next()
					};
					let (_, sent, check) = r.checks.remove(at.ok_or(Disabled)?);
					let result = handle(&mut agent, now, client(i as u16 + 1), &answer(1, &check, None));
					let counts = !r.failed && r.live(Some(sent));
					cx.require(result.is_ok() == counts, "an answer counts for 30 seconds");
					if counts {
						r.proven[i] = r.proven[i].max(Some(sent));
						if r.selected != Some(i) && r.chosen[i] {
							r.select(i);
						}
					}
				}
				Event::Wait => r.now += 11_000,
			}
			let since = r.selected.map_or(0, |i| r.proven[i].unwrap());
			r.failed |= r.now >= since + 30_000;
			let now = ms(r.now);
			while let Some((sent, data)) = poll(&mut agent, now) {
				let i = usize::from(sent.remote == client(2));
				cx.require(!r.failed, "silent after the end");
				// Only consent checks go out unasked.
				if r.selected != Some(i) {
					r.sent += 1;
				}
				// A repeat is the same check, and counts from the first.
				if !r.checks.iter().any(|(_, _, check)| *check == data) {
					r.checks.push((i, r.now, data));
				}
			}
			cx.require(r.sent <= 2 * r.requests, "at most two checks for each request");
			let selected = r.selected.filter(|_| !r.failed);
			let expected = selected.map(|i| (SERVER, client(i as u16 + 1)));
			cx.require(agent.selected(now) == expected, "media goes where the rules say");
			for i in 0..2 {
				let proven = !r.failed && r.live(r.proven[i]);
				cx.require(
					agent.proven(now, SERVER, client(i as u16 + 1)) == proven,
					"proof is exact",
				);
			}
			cx.require(agent.deadline().is_none() == r.failed, "wakes until the end");
		}
		Ok(r)
	}
}

#[test]
fn klaw_checks_lite_agent_against_rules() {
	klaw::history(Lite)
		.up_to(5)
		.cover("connected", |_, r| r.selected.is_some())
		.cover("moved", |_, r| r.moved)
		.cover("expired after connecting", |_, r| r.failed && r.selected.is_some())
		.check()
		.unwrap();
}

/// The fate of each datagram between two full agents that start in conflicting or matching roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
	Deliver,
	Drop,
	Duplicate,
	/// Behind the next one.
	Swap,
}

struct Pair([IceMode; 2]);

impl History for Pair {
	type Event = Fate;
	type Observation = bool;

	fn events(&self, _: &[Fate], _: &bool, out: &mut Vec<Fate>) {
		out.extend([Fate::Deliver, Fate::Drop, Fate::Duplicate, Fate::Swap]);
	}

	/// Whatever the network does to the first datagrams, a fair one afterwards connects both
	/// over the same pair. `Net` checks that they never disagree once both have selected.
	fn replay(&self, history: &[Fate], cx: &mut ReplayCx) -> Result<bool, Disabled> {
		let mut left = agent(self.0[0], &[client(1)], 1, 2);
		let mut right = agent(self.0[1], &[SERVER], 2, 1);
		left.add_remote(SERVER, 100).unwrap();
		right.add_remote(client(1), 100).unwrap();
		let mut net = Net::new([left, right], ms(20));
		for fate in history {
			while net.flight.is_empty() && net.now < ms(20_000) {
				let next = net.now + ms(10);
				net.run(next);
			}
			let (key, datagram) = net.flight.pop_first().ok_or(Disabled)?;
			let mut keep = |delay| {
				net.count += 1;
				net.flight.insert((key.0 + delay, net.count), datagram.clone());
			};
			match fate {
				Fate::Deliver => keep(ms(0)),
				Fate::Drop => {}
				Fate::Duplicate => {
					keep(ms(0));
					keep(ms(30));
				}
				Fate::Swap => keep(ms(90)),
			}
			let end = key.0;
			net.run(end);
		}
		let early = net.connected();
		let end = net.now + ms(9000);
		net.run(end);
		cx.require(net.connected(), "a fair network connects them");
		Ok(early)
	}
}

#[test]
fn klaw_checks_full_agents_connect() {
	use IceMode::{Controlled, Controlling};
	for modes in [
		[Controlling, Controlled],
		[Controlling, Controlling],
		[Controlled, Controlled],
	] {
		klaw::history(Pair(modes))
			.up_to(5)
			.cover("connected early", |_, &early| early)
			.check()
			.unwrap();
	}
}

/// Sessions of one mux whose peers are heard from at a few addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
	Insert,
	Remove(usize),
	/// This session's peer signs a request from this address, then maybe proves it.
	Hear(usize, usize, bool),
}

struct Shared;

impl History for Shared {
	type Event = Turn;
	type Observation = (usize, bool);

	fn events(&self, _: &[Turn], _: &(usize, bool), out: &mut Vec<Turn>) {
		out.push(Turn::Insert);
		for session in 0..2 {
			out.push(Turn::Remove(session));
			for address in 0..2 {
				out.extend([Turn::Hear(session, address, false), Turn::Hear(session, address, true)]);
			}
		}
	}

	fn replay(&self, history: &[Turn], cx: &mut ReplayCx) -> Result<(usize, bool), Disabled> {
		let mut mux = IceMux::new(NonZeroU32::new(2).unwrap());
		let mut sessions: Vec<Option<(IceSession, IceCredentials, IceAgent)>> = vec![];
		let mut owners: [Option<usize>; 2] = [None; 2];
		let mut taken = false;
		for (n, &turn) in history.iter().enumerate() {
			match turn {
				Turn::Insert => {
					let live = sessions.iter().flatten().count();
					let result = mux.insert([n as u8; 23]);
					cx.require(result.is_ok() == (live < 2), "the limit holds");
					let (session, local) = result.map_err(|_| Disabled)?;
					let mut config = IceConfig::new(
						IceMode::Lite,
						vec![SERVER],
						local.clone(),
						credentials(1),
						[n as u8; 32],
					);
					config.session = Some(session);
					sessions.push(Some((session, local, IceAgent::new(ms(0), config).unwrap())));
				}
				Turn::Remove(i) => {
					let (session, _, agent) = sessions.get_mut(i).and_then(Option::take).ok_or(Disabled)?;
					cx.require(mux.remove(session) && !mux.remove(session), "removed once");
					let late = mux.learn(ms(0), &agent, SERVER, client(9));
					cx.require(late == Err(Error::Session), "ended sessions learn nothing");
					for owner in &mut owners {
						*owner = owner.filter(|&o| o != i);
					}
				}
				Turn::Hear(i, address, prove) => {
					let (session, local, agent) = sessions.get_mut(i).and_then(Option::as_mut).ok_or(Disabled)?;
					let remote = client(address as u16 + 1);
					let username = format!("{}:{}", local.username_fragment(), credentials(1).username_fragment());
					let binding = Binding {
						priority: Some(1),
						..Binding::new(Class::Request, [0; 12])
					};
					let data = sign(binding, username.as_bytes(), local.password());
					cx.require(
						mux.route(remote, &data) == Some(*session),
						"a request names its session",
					);
					handle(agent, ms(0), remote, &data).unwrap();
					if let Some((_, check)) = poll(agent, ms(0)).filter(|_| prove) {
						let data = answer(1, &check, None);
						cx.require(
							mux.route(remote, &data) == Some(*session),
							"an answer finds its session",
						);
						handle(agent, ms(0), remote, &data).unwrap();
					}
					let proven = agent.proven(ms(0), SERVER, remote);
					let gets = proven || owners[address].is_none_or(|o| o == i);
					taken |= proven && owners[address].is_some_and(|o| o != i);
					cx.require(
						mux.learn(ms(0), agent, SERVER, remote) == Ok(gets),
						"only proof takes an address",
					);
					if gets {
						owners[address] = Some(i);
					}
				}
			}
			for (address, owner) in owners.iter().enumerate() {
				let expected = owner.map(|i| sessions[i].as_ref().unwrap().0);
				let routed = mux.route(client(address as u16 + 1), &[128, 0, 0, 0]);
				cx.require(routed == expected, "media goes to the owner");
			}
			cx.require(mux.len() == sessions.iter().flatten().count(), "counts live sessions");
		}
		Ok((mux.len(), taken))
	}
}

#[test]
fn klaw_checks_mux_against_owners() {
	klaw::history(Shared)
		.up_to(5)
		.cover("full", |_, &(len, _)| len == 2)
		.cover("taken by proof", |_, &(_, taken)| taken)
		.check()
		.unwrap();
}

/// A session is found by its fragment, a check's transaction, and an address it learned.
#[test]
fn mux_routes_one_session() {
	let mut mux = IceMux::new(NonZeroU32::new(2).unwrap());
	let (session, local) = mux.insert([1; 23]).unwrap();
	let mut config = IceConfig::new(IceMode::Lite, vec![SERVER], local.clone(), credentials(1), [1; 32]);
	config.session = Some(session);
	let mut agent = IceAgent::new(ms(0), config).unwrap();
	let username = format!("{}:{}", local.username_fragment(), credentials(1).username_fragment());
	let binding = Binding {
		priority: Some(1),
		..Binding::new(Class::Request, [0; 12])
	};
	let data = sign(binding, username.as_bytes(), local.password());
	assert_eq!(mux.route(client(1), &data), Some(session));
	handle(&mut agent, ms(0), client(1), &data).unwrap();
	let (_, check) = poll(&mut agent, ms(0)).unwrap();
	let answer = answer(1, &check, None);
	assert_eq!(mux.route(client(1), &answer), Some(session));
	handle(&mut agent, ms(0), client(1), &answer).unwrap();
	assert_eq!(mux.route(client(1), &[20]), None);
	assert_eq!(mux.learn(ms(0), &agent, SERVER, client(1)), Ok(true));
	assert_eq!(mux.route(client(1), &[20]), Some(session));
	assert!(mux.remove(session) && mux.is_empty());
	assert_eq!(mux.route(client(1), &[20]), None);
}

/// One session keeps its proven address through any number of others, and frees all it held.
#[test]
fn mux_bounds_addresses() {
	let mut mux = IceMux::new(NonZeroU32::new(2).unwrap());
	let (session, local) = mux.insert([1; 23]).unwrap();
	let mut config = IceConfig::new(IceMode::Lite, vec![SERVER], local.clone(), credentials(1), [1; 32]);
	config.session = Some(session);
	let mut agent = IceAgent::new(ms(0), config).unwrap();
	let username = format!("{}:{}", local.username_fragment(), credentials(1).username_fragment());
	let binding = Binding {
		priority: Some(1),
		..Binding::new(Class::Request, [0; 12])
	};
	let data = sign(binding, username.as_bytes(), local.password());
	handle(&mut agent, ms(0), client(1), &data).unwrap();
	let (_, check) = poll(&mut agent, ms(0)).unwrap();
	handle(&mut agent, ms(0), client(1), &answer(1, &check, None)).unwrap();
	assert_eq!(mux.learn(ms(0), &agent, SERVER, client(1)), Ok(true));
	for port in 100..1000 {
		assert_eq!(mux.learn(ms(0), &agent, SERVER, client(port)), Ok(true));
	}
	let routed = |mux: &IceMux| {
		(1..1000)
			.filter(|&p| mux.route(client(p), &[20]).is_some())
			.collect::<Vec<_>>()
	};
	let mut expected: Vec<u16> = (985..1000).collect();
	expected.insert(0, 1);
	assert_eq!(routed(&mux), expected);
	assert!(mux.remove(session));
	assert!(routed(&mux).is_empty() && mux.is_empty());
}

/// Distinct random bytes map to the exact RFC 8839 username fragment and password slices, catching
/// any off-by-one or overlapping slice range.
#[test]
fn random_credentials_use_distinct_slices() {
	let random24: [u8; 24] = std::array::from_fn(|i| i as u8);
	let creds = IceCredentials::from_random(random24);
	assert_eq!(creds.username_fragment(), "AAECAwQF");
	assert_eq!(creds.password(), "BgcICQoLDA0ODxAREhMUFRYX");

	let mut mux = IceMux::new(NonZeroU32::new(2).unwrap());
	let random23: [u8; 23] = std::array::from_fn(|i| (i + 1) as u8);
	let (_session, local) = mux.insert(random23).unwrap();
	assert_eq!(local.username_fragment(), "AAAAAAECAwQF");
	assert_eq!(local.password(), "BgcICQoLDA0ODxAREhMUFRYX");
}
