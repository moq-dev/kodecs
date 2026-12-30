use super::*;

/// Every seed gets past its framing, and each captured caller opens a connection on the
/// listener, plain or encrypted, so the fuzzer starts past the handshake.
#[test]
fn seeds_are_accepted() {
	for (index, seed) in seeds().iter().enumerate() {
		let (_, target) = TARGETS
			.iter()
			.find(|(name, _)| *name == seed.target)
			.unwrap_or_else(|| panic!("seed {index} names unknown target {}", seed.target));
		assert!(target(&seed.data), "seed {index} refused");
	}
}

/// The keys each data packet in `packets` was sent under, once per run of the same key.
fn keys<'a>(packets: impl IntoIterator<Item = &'a Packet>) -> Vec<DataEncryption> {
	let mut keys: Vec<_> = packets
		.into_iter()
		.filter_map(|packet| match packet {
			Packet::Data(data) => Some(data.encryption),
			Packet::Control(_) => None,
		})
		.collect();
	keys.dedup();
	keys
}

/// In each generated encrypted session, the side sending media rotates keys several times and
/// the receiver decrypts every packet, so the fuzzer starts from both ends of a key refresh.
#[test]
fn connection_sessions_rotate_keys() {
	for (flags, burst) in CONNECTION_SESSIONS {
		let data = connection_session(flags, burst);
		let (mut run, input) = ConnectionRun::open(&data).unwrap();
		let mut media = Vec::new();
		for record in records(input) {
			media.extend(run.step(&record));
			media.extend(Packet::parse(&mut &record.bytes[..], false));
		}
		let keys = keys(&media);
		assert!(keys.len() > 4, "flags {flags:#x} sent media under {keys:?}");
		let stats = run.connection.stats(run.now);
		assert_eq!(stats.rx_decrypt_errors, 0, "flags {flags:#x}");
		if flags & RECEIVE != 0 {
			assert!(stats.rx_decrypted_data > 100, "flags {flags:#x}: {stats:?}");
		}
	}
}

/// Each generated caller connects to this crate's listener, encrypted media flowing either way
/// under rotating keys, or is refused when it lacks the listener's passphrase.
#[test]
fn caller_sessions_connect() {
	for (flags, listener) in CALLER_SESSIONS {
		let data = caller_session(flags, listener);
		let (mut caller, _) = CallerRun::new(flags);
		let mut media = Vec::new();
		for record in records(&data[1..]) {
			media.extend(caller.step(&record));
			media.extend(Packet::parse(&mut &record.bytes[..], false));
		}
		// A listener with a passphrase refuses a caller without one.
		let refused = listener.is_some() && encryption(flags).is_none();
		match caller.phase {
			Phase::Ended if refused => {}
			Phase::Connected if !refused => {
				let stats = caller.run.connection.stats(caller.run.now);
				assert_eq!(stats.rx_decrypt_errors, 0, "flags {flags:#x}");
				let keys = keys(&media);
				match listener {
					None => assert_eq!(keys, [DataEncryption::None], "flags {flags:#x}"),
					Some(_) => assert!(keys.len() > 2, "flags {flags:#x} carried media under {keys:?}"),
				}
				if flags & RECEIVE != 0 {
					assert!(stats.rx_decrypted_data > 50, "flags {flags:#x}: {stats:?}");
				}
			}
			_ => panic!("flags {flags:#x} against a listener keyed for {listener:?} ended otherwise"),
		}
	}
}

#[test]
fn slow_conclusion_starts_a_new_keepalive_interval() {
	let data = caller_session(ADAPT, None);
	let mut replies = records(&data[1..]);
	let (mut caller, _) = CallerRun::new(ADAPT);
	caller.step(&replies.next().unwrap());
	assert!(caller.concluded);
	let mut reply = replies.next().unwrap();
	reply.gap = Duration::from_millis(1_100);
	// The retry timer fires before the answer arrives. Opening the
	// connection must not add a keepalive to that retransmission.
	let sent = caller.step(&reply);
	assert_eq!(sent.len(), 1);
	assert_eq!(handshake(&sent[0]).unwrap().shake_type, ShakeType::Conclusion);
	assert_eq!(caller.phase, Phase::Connected);
	let due = caller.run.now.saturating_add(Duration::from_secs(1));
	assert_eq!(caller.run.connection.poll_timeout(), Some(due));
	assert!(matches!(
		transmit(&mut caller.run.connection, due),
		Some(Packet::Control(control)) if control.control_type == ControlTypes::KeepAlive
	));
}

/// A caller connects to libsrt's listener in the plain capture, so the fuzzer starts from a
/// response this crate did not write.
#[test]
fn caller_connects_to_libsrt() {
	let (_, capture) = CAPTURES[0];
	let data = capture_side(ADAPT, capture, 1);
	let (mut caller, _) = CallerRun::new(ADAPT);
	for record in records(&data[1..]) {
		caller.step(&record);
	}
	assert_eq!(caller.phase, Phase::Connected);
}

/// Replay the inputs committed under `fuzz/regressions/`, so a bug the fuzzer found stays
/// fixed on the stable toolchain, in the suite CI already runs.
#[test]
fn regressions() {
	let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
		.join("fuzz/regressions");

	for &(name, target) in TARGETS {
		let dir = root.join(name);
		// Skip only a missing directory, so an unreadable one fails instead of passing empty.
		if !dir.try_exists().expect("could not check the regression directory") {
			continue;
		}
		let entries = std::fs::read_dir(&dir).expect("could not read the regression directory");
		for entry in entries {
			let path = entry.expect("could not read the regression directory").path();
			let data = std::fs::read(&path).expect("could not read a regression input");
			target(&data);
		}
	}
}

/// A caller restarting from its address gets a connection beside its first, and removing that one
/// leaves the second.
#[test]
fn restart_keeps_both_connections() {
	let now = start();
	let mut server = Server::new(None);
	// Replay the plain induction and conclusion with two different caller socket IDs.
	let sockets = [1u32, 2].map(|caller| {
		for record in records(CAPTURES[0].1).filter(|r| r.port == 0).take(2) {
			let mut bytes = record.bytes.to_vec();
			bytes[40..44].copy_from_slice(&caller.to_be_bytes());
			adapt(&mut bytes, None, server.peers.get(&peer()).and_then(|p| p.cookie));
			server.handle(now, peer(), &bytes, 0);
			server.drive(now);
		}
		server.peers[&peer()].socket.unwrap()
	});
	assert_ne!(sockets[0], sockets[1]);
	let greet = |server: &mut Server| {
		for dest_sockid in sockets {
			let packet = Packet::from(ControlPacket {
				timestamp: TimeStamp::from_micros(0),
				dest_sockid,
				control_type: ControlTypes::KeepAlive,
			});
			server.handle(now, peer(), &serialize(&packet), 0);
		}
	};
	greet(&mut server);
	let heard = |server: &Server| {
		sockets.map(|socket| {
			let mut connections = server.connections.values();
			let connection = connections.find(|c| c.engine().settings().local_sockid == socket);
			connection.map(|connection| connection.stats(now).rx_all_packets)
		})
	};
	assert_eq!(heard(&server), [Some(1), Some(1)]);

	let first = |connection: &Connection| connection.engine().settings().local_sockid == sockets[0];
	let id = *server.connections.iter().find(|(_, c)| first(c)).unwrap().0;
	server.connections.remove(&id);
	server.listener.remove(id);
	greet(&mut server);
	assert_eq!(heard(&server), [None, Some(2)]);
	assert_eq!(server.listener.stats().rx_unsolicited, 1);
}
