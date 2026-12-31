//! The stateful fuzz target body for whole sessions.
use super::support::Events;
use kodecs_webrtc::{
	DtlsIdentity, IceConfig, IceCredentials, IceMode, Received, RtcpPacket, Session, SessionConfig, SessionError,
	SessionState, Setup,
};
use std::{collections::VecDeque, net::SocketAddr, sync::LazyLock, time::Duration};

static IDENTITIES: LazyLock<[DtlsIdentity; 2]> = LazyLock::new(|| [(); 2].map(|()| DtlsIdentity::generate().unwrap()));

fn address(side: usize) -> SocketAddr {
	([192, 0, 2, side as u8 + 1], 5000).into()
}

fn session(side: usize, setup: Setup) -> Session {
	let credentials = |side: usize| IceCredentials::from_random([side as u8 + 1; 24]);
	let ice = IceConfig::new(
		[IceMode::Lite, IceMode::Controlling][side],
		vec![address(side)],
		credentials(side),
		credentials(1 - side),
		[side as u8 + 1; 32],
	);
	let fingerprint = IDENTITIES[1 - side].fingerprint();
	Session::new(
		Duration::ZERO,
		SessionConfig::new(ice, IDENTITIES[side].clone(), setup, fingerprint),
	)
	.unwrap()
}

struct Pair {
	now: Duration,
	sessions: [Session; 2],
	/// What each side has yet to receive.
	flight: [VecDeque<Vec<u8>>; 2],
	/// How many reports each side received.
	reports: [u32; 2],
}

impl Pair {
	/// Failure is final, and nothing else is an error.
	fn check<T>(&self, side: usize, result: Result<T, SessionError>) -> Option<T> {
		match result {
			Ok(value) => Some(value),
			Err(SessionError::Failed(failure)) => {
				assert_eq!(self.sessions[side].state(), SessionState::Failed(failure));
				assert_eq!(self.sessions[side].deadline(), None);
				None
			}
			Err(error) => panic!("{error}"),
		}
	}

	fn poll(&mut self, side: usize) {
		let mut out = [0; 1200];
		loop {
			let sent = self.sessions[side].poll_transmit(self.now, &mut out);
			let Some(Some(sent)) = self.check(side, sent) else {
				return;
			};
			assert_eq!((sent.local, sent.remote), (address(side), address(1 - side)));
			self.flight[1 - side].push_back(out[..sent.len].to_vec());
		}
	}

	fn receive(&mut self, side: usize, remote: SocketAddr, mut data: Vec<u8>) {
		let received = self.sessions[side].handle_input(self.now, address(side), remote, &mut data);
		let report = matches!(&received, Ok(Received::Rtcp(packets)) if !packets.is_empty());
		self.reports[side] += u32::from(report);
		let received = received.map(drop);
		self.check(side, received);
		self.poll(side);
	}

	/// Let time pass on a perfect network.
	fn run(&mut self, steps: u32) {
		for _ in 0..steps {
			self.now += Duration::from_millis(20);
			for side in [0, 1] {
				self.poll(side);
			}
			while let Some(side) = (0..2).find(|&side| !self.flight[side].is_empty()) {
				let data = self.flight[side].pop_front().unwrap();
				self.receive(side, address(1 - side), data);
			}
		}
	}

	fn connected(&self) -> bool {
		self.sessions
			.iter()
			.all(|session| session.state() == SessionState::Connected)
	}
}

/// Two sessions and whoever sits between them, from the first check, or once connected if the first
/// byte is odd. Nothing forged ends a connected session. Returns whether both were connected.
///
/// The identities and the engine's own random numbers differ in each run, so an input that corrupts
/// the handshake may not do the same twice.
pub fn webrtc_session(data: &[u8]) -> bool {
	let mut events = Events(data);
	let config = events.byte();
	let setups = if config & 2 == 0 {
		[Setup::Passive, Setup::Active]
	} else {
		[Setup::Active, Setup::Passive]
	};
	let mut sessions = [session(0, setups[0]), session(1, setups[1])];
	sessions[1].add_remote(address(0), 1).unwrap();
	let mut pair = Pair {
		now: Duration::from_millis(1),
		sessions,
		flight: Default::default(),
		reports: [0; 2],
	};
	let established = config & 1 == 1;
	if established {
		pair.run(30);
		assert!(pair.connected());
	}
	while !events.0.is_empty() {
		let kind = events.byte();
		let side = usize::from(kind >> 7);
		let arg = events.byte();
		match kind % 8 {
			// Forge a datagram, usually from the path the peer proved.
			0 | 1 => {
				let remote = if arg & 1 == 0 {
					address(1 - side)
				} else {
					([203, 0, 113, 9], 9).into()
				};
				let data = events.take(usize::from(arg >> 1)).to_vec();
				pair.receive(side, remote, data);
			}
			// Deliver, duplicate, corrupt or lose what is under way.
			2 | 3 => {
				if let Some(data) = pair.flight[side].pop_front() {
					pair.receive(side, address(1 - side), data);
				}
			}
			4 => {
				if let Some(data) = pair.flight[side].front().cloned() {
					pair.receive(side, address(1 - side), data);
				}
			}
			5 => {
				let at = usize::from(events.byte());
				if let Some(data) = pair.flight[side].front_mut() {
					let at = at % data.len();
					data[at] ^= arg;
				}
			}
			6 => drop(pair.flight[side].pop_front()),
			_ => {
				pair.now += Duration::from_millis(u64::from(arg));
				pair.poll(side);
			}
		}
		// Consent outlasts what one input spends on losing datagrams.
		if established && pair.now < Duration::from_secs(20) {
			assert!(pair.connected(), "a forgery ended a session: {:?}", pair.sessions);
		}
	}
	let connected = pair.connected();
	if established && pair.now < Duration::from_secs(20) {
		pair.run(5);
		let mut out = [0; 1200];
		for side in 0..2 {
			let before = pair.reports[1 - side];
			let report = [RtcpPacket::Pli { sender: 1, media: 2 }];
			let sent = pair.sessions[side].send_rtcp(pair.now, &report, &mut out).unwrap();
			pair.receive(1 - side, address(side), out[..sent.len].to_vec());
			assert_eq!(pair.reports[1 - side], before + 1, "media still flows");
		}
	}
	connected
}
