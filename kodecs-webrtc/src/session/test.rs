use super::*;
use crate::api::IceState;
use klaw::{Disabled, History, ReplayCx};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Ice(IceState),
	Dtls(DtlsStep),
	Settle,
}

struct GateModel;

/// Everything the gate was told, in a form with no transitions.
#[derive(Debug)]
struct Seen {
	state: SessionState,
	connected: bool,
}

impl History for GateModel {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], _: &Seen, out: &mut Vec<Event>) {
		out.extend([
			Event::Ice(IceState::Connected),
			Event::Ice(IceState::Failed),
			Event::Dtls(DtlsStep::Certificate(true)),
			Event::Dtls(DtlsStep::Certificate(false)),
			Event::Dtls(DtlsStep::Keys),
			Event::Dtls(DtlsStep::Finished),
			Event::Dtls(DtlsStep::Failed),
			Event::Dtls(DtlsStep::Closed),
			Event::Settle,
		]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		let mut gate = Gate::new();
		let mut connected = false;
		for (i, &event) in history.iter().enumerate() {
			let before = gate.state();
			// The session feeds DTLS nothing before ICE has a path.
			if before == SessionState::Connecting && !matches!(event, Event::Ice(_)) {
				return Err(Disabled);
			}
			match event {
				Event::Ice(state) => gate.ice(state),
				Event::Dtls(step) => gate.dtls(step),
				Event::Settle => gate.settle(),
			}
			let state = gate.state();
			let past = &history[..=i];
			let had = |event| past.contains(&event);
			if let SessionState::Failed(_) = before {
				cx.require(state == before, "failure is final");
			}
			if state == SessionState::Connected {
				connected = true;
				cx.require(
					had(Event::Ice(IceState::Connected))
						&& had(Event::Dtls(DtlsStep::Certificate(true)))
						&& had(Event::Dtls(DtlsStep::Keys))
						&& had(Event::Dtls(DtlsStep::Finished)),
					"media needs a path, the signaled certificate, keys and a finished handshake",
				);
				cx.require(
					!had(Event::Ice(IceState::Failed)) && !had(Event::Dtls(DtlsStep::Certificate(false))),
					"no media after lost consent or a strange certificate",
				);
			}
			if event == Event::Settle && had(Event::Dtls(DtlsStep::Finished)) {
				cx.require(state != SessionState::Securing, "a finished handshake settles");
			}
		}
		Ok(Seen {
			state: gate.state(),
			connected,
		})
	}
}

#[test]
fn klaw_opens_the_gate_only_for_a_secured_path() {
	klaw::history(GateModel)
		.up_to(6)
		.cover("connected", |_, seen| seen.state == SessionState::Connected)
		.cover("consent lost while connected", |_, seen| {
			seen.connected && seen.state == SessionState::Failed(SessionFailure::Ice)
		})
		.cover("closed while connected", |_, seen| {
			seen.connected && seen.state == SessionState::Failed(SessionFailure::Closed)
		})
		.cover("no profile", |_, seen| {
			seen.state == SessionState::Failed(SessionFailure::Profile)
		})
		.check()
		.unwrap();
}

/// RFC 5764 section 4.2 puts the client's key and salt first.
#[test]
fn splits_the_exported_keys() {
	let material: Vec<u8> = (0..60).collect();
	let profile = dimpl::SrtpProfile::AES128_CM_SHA1_80;
	assert_eq!(profile.keying_material_len(), material.len());
	let theirs = |client, expected: [u8; 16], salt: &[u8]| {
		let (_, theirs) = srtp_keys(&material, profile, client).unwrap();
		// Sealed by hand under the expected key, it opens.
		let mut sender = SrtpSender::new(SrtpKey::new(SrtpProfile::Aes128CmSha1_80, expected, salt).unwrap());
		let mut data = [0x80, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 7].to_vec();
		data.resize(23, 0);
		assert_eq!(sender.protect_rtp(&mut data, 13), Ok(23));
		let mut receiver = SrtpReceiver::new(theirs, NonZeroUsize::MIN);
		assert_eq!(receiver.unprotect_rtp(&mut data).unwrap()[12], 7);
	};
	theirs(false, std::array::from_fn(|i| i as u8), &material[32..46]);
	theirs(true, std::array::from_fn(|i| i as u8 + 16), &material[46..]);
	let gcm = dimpl::SrtpProfile::AEAD_AES_128_GCM;
	assert!(srtp_keys(&material[..56], gcm, true).is_ok());
	assert!(srtp_keys(&material, gcm, true).is_err());
}

#[test]
fn the_clock_never_runs_back() {
	let origin = Duration::from_secs(5);
	let mut clock = Clock::new(origin);
	let epoch = clock.epoch;
	assert_eq!(clock.instant(Duration::ZERO), epoch);
	let hour = Duration::from_secs(3600);
	assert_eq!(clock.instant(origin + hour), epoch + hour);
	assert_eq!(clock.since_origin(epoch + hour), origin + hour);
	// Past the last `Instant`, time stops where it was rather than at the start.
	assert_eq!(clock.instant(Duration::MAX), epoch + hour);
	assert_eq!(clock.instant(origin), epoch + hour);
}

#[test]
fn bounds_a_certificate() {
	assert_eq!(room(0), Some(vec![]));
	assert_eq!(room(CERTIFICATE).unwrap().len(), CERTIFICATE);
	assert_eq!(room(CERTIFICATE + 1), None);
	assert_eq!(room(usize::MAX), None);
}

#[test]
fn unwind_safe() {
	fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
	check::<Session>();
	check::<SrtpSender>();
	check::<SrtpReceiver>();
	check::<IceAgent>();
	check::<crate::IceMux>();
	check::<DtlsIdentity>();
	check::<crate::Packetizer>();
	check::<crate::Payload<'_>>();
	check::<crate::SharedRing>();
	check::<crate::Transmission<'_, '_>>();
	check::<crate::ViewerCursor>();
	check::<crate::RtpPacket<'_>>();
	check::<crate::StunMessage<'_>>();
	check::<crate::TransportCc>();
}

#[derive(Clone, Debug)]
enum MockOutput {
	Packet(Vec<u8>),
	TooSmallThenPacket(usize, Vec<u8>),
	TooSmallThenCert(usize, Vec<u8>),
	Timeout(Duration),
	Connected,
	PeerCert(Vec<u8>),
	Keys(Vec<u8>, SrtpProfile),
	UnsupportedKeys,
	CloseNotify,
}

struct MockDtls {
	active: bool,
	outputs: std::collections::VecDeque<MockOutput>,
	pending_large: Option<MockOutput>,
	fail_timeout: bool,
	packet_mode: Result<bool, ()>,
	close_ok: bool,
	timeouts: usize,
	packets_in: usize,
	closed: bool,
}

impl MockDtls {
	fn new(active: bool) -> Self {
		Self {
			active,
			outputs: std::collections::VecDeque::new(),
			pending_large: None,
			fail_timeout: false,
			packet_mode: Ok(true),
			close_ok: true,
			timeouts: 0,
			packets_in: 0,
			closed: false,
		}
	}
}

impl DtlsEngine for MockDtls {
	fn is_active(&self) -> bool {
		self.active
	}

	fn handle_timeout(&mut self, _now: Duration) -> Result<(), ()> {
		self.timeouts += 1;
		if self.fail_timeout { Err(()) } else { Ok(()) }
	}

	fn handle_packet(&mut self, _data: &[u8]) -> Result<bool, ()> {
		self.packets_in += 1;
		self.packet_mode
	}

	fn poll_output<'a>(&mut self, out: &'a mut [u8]) -> DtlsOutput<'a> {
		if let Some(next) = self.pending_large.take() {
			return match next {
				MockOutput::Packet(bytes) => {
					out[..bytes.len()].copy_from_slice(&bytes);
					DtlsOutput::Packet(bytes.len())
				}
				MockOutput::PeerCert(cert) => {
					out[..cert.len()].copy_from_slice(&cert);
					DtlsOutput::PeerCert(&out[..cert.len()])
				}
				_ => DtlsOutput::Other,
			};
		}
		match self.outputs.pop_front() {
			Some(MockOutput::Packet(bytes)) => {
				out[..bytes.len()].copy_from_slice(&bytes);
				DtlsOutput::Packet(bytes.len())
			}
			Some(MockOutput::TooSmallThenPacket(needed, bytes)) => {
				self.pending_large = Some(MockOutput::Packet(bytes));
				DtlsOutput::BufferTooSmall(needed)
			}
			Some(MockOutput::TooSmallThenCert(needed, cert)) => {
				self.pending_large = Some(MockOutput::PeerCert(cert));
				DtlsOutput::BufferTooSmall(needed)
			}
			Some(MockOutput::Timeout(at)) => DtlsOutput::Timeout(at),
			Some(MockOutput::Connected) => DtlsOutput::Connected,
			Some(MockOutput::PeerCert(cert)) => {
				out[..cert.len()].copy_from_slice(&cert);
				DtlsOutput::PeerCert(&out[..cert.len()])
			}
			Some(MockOutput::Keys(mat, profile)) => DtlsOutput::KeyingMaterial(zeroize::Zeroizing::new(mat), profile),
			Some(MockOutput::UnsupportedKeys) => DtlsOutput::UnsupportedKeyingMaterial,
			Some(MockOutput::CloseNotify) => DtlsOutput::CloseNotify,
			None => DtlsOutput::Other,
		}
	}

	fn close(&mut self) -> Result<(), ()> {
		self.closed = true;
		if self.close_ok { Ok(()) } else { Err(()) }
	}

	fn last_error(&self) -> Option<&(dyn std::error::Error + 'static)> {
		None
	}
}

/// Independent verification of `SessionCore` and the narrow `DtlsEngine` boundary without `dimpl`.
#[test]
fn mock_dtls_engine_drives_session_core_end_to_end() {
	let local: SocketAddr = ([192, 0, 2, 1], 3478).into();
	let remote: SocketAddr = ([198, 51, 100, 7], 40_000).into();
	let ours = crate::IceCredentials::from_random([1; 24]);
	let theirs = crate::IceCredentials::from_random([2; 24]);
	let ice_cfg = IceConfig::new(crate::IceMode::Lite, vec![local], ours.clone(), theirs.clone(), [3; 32]);
	let ice = IceAgent::new(Duration::ZERO, ice_cfg).unwrap();
	let cert = b"mock-peer-certificate";
	let fp = fingerprint(cert);
	let core = SessionCore::new(time(Duration::ZERO), Setup::Passive, 1200).unwrap();
	let mut mock = MockDtls::new(false);
	mock.outputs.push_back(MockOutput::Packet(vec![0x16, 1, 2, 3]));
	mock.outputs.push_back(MockOutput::Timeout(Duration::from_secs(2)));
	let mut session = SessionInner::with_engine(core, ice, mock, fp, NonZeroUsize::new(4).unwrap());

	assert_eq!(session.state(), SessionState::Connecting);
	// Prove and nominate the ICE path so DTLS starts.
	let req_binding = crate::Binding {
		priority: Some(100),
		role: Some(crate::Role::Controlling(9)),
		use_candidate: true,
		..crate::Binding::new(crate::Class::Request, [7; 12])
	};
	let username = format!("{}:{}", ours.username_fragment(), theirs.username_fragment());
	let mut req = [0u8; 256];
	let req_len = crate::write_stun(
		&mut req,
		req_binding,
		username.as_bytes(),
		Some(ours.password().as_bytes()),
	)
	.unwrap();
	assert!(matches!(
		session.handle_input(Duration::from_millis(10), local, remote, &mut req[..req_len]),
		Ok(Received::Handled)
	));
	// Pending STUN reply must win priority and pull deadline to `now`.
	assert_eq!(session.deadline(), Some(Duration::from_millis(10)));
	let mut out = [0u8; 1200];
	let reply = session
		.poll_transmit(Duration::from_millis(10), &mut out)
		.unwrap()
		.unwrap();
	assert_eq!((reply.local, reply.remote), (local, remote));
	// Poll ICE check, answer it to complete ICE.
	let check = session
		.poll_transmit(Duration::from_millis(10), &mut out)
		.unwrap()
		.unwrap();
	let parsed_check = crate::StunMessage::parse(&out[..check.len]).unwrap();
	let ans_binding = crate::Binding {
		mapped: Some(local.try_into().unwrap()),
		..crate::Binding::new(crate::Class::Success, parsed_check.binding.transaction)
	};
	let mut ans = [0u8; 128];
	let ans_len = crate::write_stun(&mut ans, ans_binding, &[], Some(theirs.password().as_bytes())).unwrap();
	assert!(matches!(
		session.handle_input(Duration::from_millis(20), local, remote, &mut ans[..ans_len]),
		Ok(Received::Handled)
	));
	assert_eq!(session.state(), SessionState::Securing);
	// DTLS is still dirty, so incoming DTLS must drop with NotReady until polled.
	let mut dtls_in = [0x16u8; 20];
	assert!(matches!(
		session.handle_input(Duration::from_millis(20), local, remote, &mut dtls_in),
		Ok(Received::Dropped(Error::NotReady))
	));
	// Poll emits mock DTLS packet, then timeout clears dirty and sets DTLS deadline.
	let dtls_tx = session
		.poll_transmit(Duration::from_millis(20), &mut out)
		.unwrap()
		.unwrap();
	assert_eq!(&out[..dtls_tx.len], &[0x16, 1, 2, 3]);
	assert_eq!(
		session.poll_transmit(Duration::from_millis(20), &mut out).unwrap(),
		None
	);
	assert_eq!(session.deadline(), Some(Duration::from_secs(2)));

	// Queue certificate + GCM keys + Connected + Timeout, feed DTLS packet, and reach Connected.
	session
		.dtls
		.outputs
		.push_back(MockOutput::TooSmallThenCert(cert.len(), cert.to_vec()));
	session
		.dtls
		.outputs
		.push_back(MockOutput::Keys(vec![5u8; 56], SrtpProfile::AeadAes128Gcm));
	session.dtls.outputs.push_back(MockOutput::Connected);
	session
		.dtls
		.outputs
		.push_back(MockOutput::Timeout(Duration::from_secs(10)));
	assert!(matches!(
		session.handle_input(Duration::from_millis(30), local, remote, &mut dtls_in),
		Ok(Received::Handled)
	));
	assert_eq!(
		session.poll_transmit(Duration::from_millis(30), &mut out).unwrap(),
		None
	);
	assert_eq!(session.state(), SessionState::Connected);

	// Media can now flow and close stops it immediately.
	let rtp = RtpPacket::new(
		crate::Header {
			marker: true,
			payload_type: 96,
			sequence: 1,
			timestamp: 100,
			ssrc: 42,
		},
		b"hello",
	);
	assert!(session.send_rtp(Duration::from_millis(35), &rtp, &mut out).is_ok());
	session.close();
	assert_eq!(
		session.send_rtp(Duration::from_millis(35), &rtp, &mut out),
		Err(SessionError::Packet(Error::NotReady))
	);
	session
		.dtls
		.outputs
		.push_back(MockOutput::Timeout(Duration::from_secs(10)));
	assert_eq!(
		session.poll_transmit(Duration::from_millis(35), &mut out),
		Err(SessionError::Failed(SessionFailure::Closed))
	);
	assert_eq!(session.deadline(), None);

	// Verify oversized DTLS packet, unsupported SRTP profile, and remote CloseNotify.
	for (outputs, expected) in [
		(
			vec![MockOutput::TooSmallThenPacket(1500, vec![0x16; 1500])],
			SessionFailure::Dtls,
		),
		(
			vec![
				MockOutput::PeerCert(cert.to_vec()),
				MockOutput::UnsupportedKeys,
				MockOutput::Connected,
				MockOutput::Timeout(Duration::from_secs(5)),
			],
			SessionFailure::Profile,
		),
		(vec![MockOutput::CloseNotify], SessionFailure::Closed),
	] {
		let ice_cfg = IceConfig::new(crate::IceMode::Lite, vec![local], ours.clone(), theirs.clone(), [3; 32]);
		let ice = IceAgent::new(Duration::ZERO, ice_cfg).unwrap();
		let core = SessionCore::new(time(Duration::ZERO), Setup::Passive, 1200).unwrap();
		let mut mock = MockDtls::new(false);
		mock.outputs.extend(outputs);
		let mut s = SessionInner::with_engine(core, ice, mock, fp, NonZeroUsize::new(4).unwrap());
		s.handle_input(Duration::from_millis(10), local, remote, &mut req[..req_len])
			.unwrap();
		s.poll_transmit(Duration::from_millis(10), &mut out).unwrap().unwrap();
		let check = s.poll_transmit(Duration::from_millis(10), &mut out).unwrap().unwrap();
		let parsed_check = crate::StunMessage::parse(&out[..check.len]).unwrap();
		let ans_binding = crate::Binding {
			mapped: Some(local.try_into().unwrap()),
			..crate::Binding::new(crate::Class::Success, parsed_check.binding.transaction)
		};
		let ans_len = crate::write_stun(&mut ans, ans_binding, &[], Some(theirs.password().as_bytes())).unwrap();
		s.handle_input(Duration::from_millis(20), local, remote, &mut ans[..ans_len])
			.unwrap();
		assert_eq!(
			s.poll_transmit(Duration::from_millis(20), &mut out),
			Err(SessionError::Failed(expected))
		);
	}
}

/// Independent pure-Rust reference for `SessionCore` transitions and deadlines.
#[derive(Clone)]
struct RefSessionCore {
	gate: Gate,
	mtu: usize,
	dirty: bool,
	closing: bool,
	has_reply: bool,
	has_srtp: bool,
	dtls_deadline: Option<Duration>,
	now: Duration,
}

impl RefSessionCore {
	fn new(now: Duration, mtu: usize) -> Self {
		Self {
			gate: Gate::new(),
			mtu,
			dirty: true,
			closing: false,
			has_reply: false,
			has_srtp: false,
			dtls_deadline: Some(now),
			now,
		}
	}

	fn verdict(&self) -> Result<(), SessionFailure> {
		match self.gate.state() {
			SessionState::Failed(f) => Err(f),
			_ => Ok(()),
		}
	}

	fn begin_step(&mut self, now: Duration) -> Result<Duration, SessionFailure> {
		self.verdict()?;
		self.now = self.now.max(now);
		Ok(self.now)
	}

	fn apply_ice(&mut self, ice: IceState) -> Result<(), SessionFailure> {
		self.verdict()?;
		self.gate.ice(ice);
		self.verdict()
	}

	fn route_input(
		&mut self,
		ice: IceState,
		data: &[u8],
		proven: bool,
		selected: bool,
	) -> Result<InputAction, SessionFailure> {
		self.apply_ice(ice)?;
		let Some(protocol) = api::demux(data) else {
			return Ok(InputAction::Drop(Error::Protocol));
		};
		if protocol == api::Protocol::Stun {
			return Ok(InputAction::Stun);
		}
		if !proven {
			return Ok(InputAction::Drop(Error::Candidate));
		}
		if protocol == api::Protocol::Dtls {
			if self.dirty || !selected {
				return Ok(InputAction::Drop(Error::NotReady));
			}
			return Ok(InputAction::Dtls);
		}
		if self.gate.state() != SessionState::Connected || self.closing || !self.has_srtp {
			return Ok(InputAction::Drop(Error::NotReady));
		}
		if protocol == api::Protocol::Rtp {
			Ok(InputAction::Rtp)
		} else {
			Ok(InputAction::Rtcp)
		}
	}

	fn deadline(&self, selected: bool, ice_deadline: Option<Duration>) -> Option<Duration> {
		self.verdict().ok()?;
		if self.has_reply || (selected && self.dirty) {
			return Some(self.now);
		}
		let dtls = self.dtls_deadline.filter(|_| selected);
		ice_deadline.into_iter().chain(dtls).min()
	}
}

#[test]
fn session_core_matches_rust_oracle_across_seeded_histories() {
	for seed in 0..64u64 {
		let mut z = seed.wrapping_add(1);
		let mut next = || {
			z = z.wrapping_mul(0x9e37_79b9_7f4a_7c15);
			z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
			z ^= z >> 31;
			z
		};
		let start = Duration::from_millis(next() % 5000);
		let mtu = 592 + (next() as usize % 2000);
		let setup = if next() % 2 == 0 { Setup::Active } else { Setup::Passive };
		let mut actual = SessionCore::new(time(start), setup, mtu).unwrap();
		let mut oracle = RefSessionCore::new(start, mtu);

		for _ in 0..40 {
			let step_now = Duration::from_millis(next() % 20_000);
			let ice = match next() % 5 {
				0 => IceState::Checking,
				1..=3 => IceState::Connected,
				_ => IceState::Failed,
			};
			let proven = next() % 3 != 0;
			let selected = ice == IceState::Connected && next() % 4 != 0;
			let ice_dl = (next() % 2 == 0).then(|| Duration::from_millis(next() % 25_000));

			assert_eq!(actual.state(), oracle.gate.state());
			assert_eq!(
				actual.deadline(selected, ice_dl.map(time)).map(duration),
				oracle.deadline(selected, ice_dl)
			);

			match next() % 8 {
				0 => {
					let r1 = actual.begin_step(time(step_now)).map(duration);
					let r2 = oracle.begin_step(step_now);
					assert_eq!(r1, r2);
				}
				1 => {
					let data: &[u8] = match next() % 5 {
						0 => &[0, 1],
						1 => &[22, 1],
						2 => &[128, 96],
						3 => &[128, 200],
						_ => &[100, 1],
					};
					assert_eq!(
						actual.route_input(ice, data, proven, selected),
						oracle.route_input(ice, data, proven, selected)
					);
				}
				2 => {
					let has_reply = next() % 2 == 0;
					let r1 = actual.on_stun_result(ice, has_reply);
					if has_reply {
						oracle.has_reply = true;
					}
					let r2 = oracle.apply_ice(ice);
					assert_eq!(r1, r2);
				}
				3 => {
					let out_len = if next() % 3 == 0 { mtu - 1 } else { mtu };
					let r1 = actual.begin_poll(ice, out_len);
					let r2 = match oracle.apply_ice(ice) {
						Err(f) => Err(PollError::Failed(f)),
						Ok(()) if out_len < oracle.mtu => Err(PollError::Packet(Error::Short)),
						Ok(()) if oracle.has_reply => {
							oracle.has_reply = false;
							Ok(TransmitAction::SendReply)
						}
						Ok(()) => Ok(TransmitAction::PollIce),
					};
					assert_eq!(r1, r2);
				}
				4 => {
					let r1 = actual.after_ice_poll(ice, selected);
					let r2 = oracle.apply_ice(ice).map(|()| {
						if !selected {
							TransmitAction::Done
						} else if oracle.dtls_deadline.is_some_and(|dl| dl <= oracle.now) {
							oracle.dtls_deadline = None;
							oracle.dirty = true;
							TransmitAction::DtlsTimeout
						} else if oracle.dirty {
							TransmitAction::PollDtls
						} else {
							TransmitAction::Done
						}
					});
					assert_eq!(r1, r2);
				}
				5 => {
					let ev = match next() % 8 {
						0 => DtlsEvent::Packet(false),
						1 => DtlsEvent::Packet(true),
						2 => DtlsEvent::Timeout(time(step_now)),
						3 => DtlsEvent::Connected,
						4 => DtlsEvent::PeerCert(next() % 4 != 0),
						5 => DtlsEvent::Keys(next() % 4 != 0),
						6 => DtlsEvent::CloseNotify,
						_ => DtlsEvent::Other,
					};
					let r1 = actual.on_dtls_output(ev);
					let r2 = (|| -> Result<DtlsPollDecision, SessionFailure> {
						match ev {
							DtlsEvent::Packet(false) => return Ok(DtlsPollDecision::EmitPacket),
							DtlsEvent::Packet(true) | DtlsEvent::OversizedTooLarge => {
								oracle.gate.dtls(DtlsStep::Failed);
							}
							DtlsEvent::Timeout(t) => {
								oracle.dtls_deadline = Some(duration(t));
								oracle.dirty = false;
								oracle.gate.settle();
								if oracle.closing {
									oracle.gate.dtls(DtlsStep::Closed);
								}
							}
							DtlsEvent::Connected => oracle.gate.dtls(DtlsStep::Finished),
							DtlsEvent::PeerCert(ok) => oracle.gate.dtls(DtlsStep::Certificate(ok)),
							DtlsEvent::Keys(ok) => {
								if ok {
									oracle.has_srtp = true;
									oracle.gate.dtls(DtlsStep::Keys);
								}
							}
							DtlsEvent::CloseNotify => oracle.gate.dtls(DtlsStep::Closed),
							DtlsEvent::Other => {}
						}
						oracle.verdict()?;
						Ok(if oracle.dirty {
							DtlsPollDecision::Continue
						} else {
							DtlsPollDecision::Done
						})
					})();
					assert_eq!(r1, r2);
				}
				6 => {
					let dtls_ok = next() % 4 != 0;
					let b1 = actual.begin_close();
					let b2 = if oracle.verdict().is_err() || oracle.closing {
						false
					} else {
						oracle.closing = true;
						oracle.dirty = true;
						true
					};
					assert_eq!(b1, b2);
					if b1 {
						actual.finish_close(dtls_ok);
						if !dtls_ok || oracle.gate.state() != SessionState::Connected {
							oracle.gate.dtls(DtlsStep::Closed);
						}
					}
				}
				_ => {
					let r1 = actual.can_send(ice, selected);
					let r2 = oracle.apply_ice(ice).map(|()| {
						selected && oracle.gate.state() == SessionState::Connected && !oracle.closing && oracle.has_srtp
					});
					assert_eq!(r1, r2);
				}
			}
		}
	}
}
