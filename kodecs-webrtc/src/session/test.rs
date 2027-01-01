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
