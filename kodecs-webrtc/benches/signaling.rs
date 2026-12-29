//! What a server on one shared port pays for each signaling packet and each offer.
//!
//! Run with `cargo bench -p kodecs-webrtc --bench signaling`.
use kodecs_webrtc::{
	Description, IceAgent, IceConfig, IceCredentials, IceMode, IceMux, IceSession, StunMessage, parse_offer,
	write_offer,
};
use std::{net::SocketAddr, num::NonZeroU32, time::Duration};
use swole::bench;

const OFFER: &str = include_str!("../tests/data/offers/chrome-159-whip.sdp");
const START: Duration = Duration::ZERO;

fn server() -> SocketAddr {
	([192, 0, 2, 1], 3478).into()
}

fn client(port: u16) -> SocketAddr {
	([198, 51, 100, 7], port).into()
}

fn credentials(seed: u8) -> IceCredentials {
	IceCredentials::from_random([seed; 24])
}

/// A lite server's agent, and a check that its peer signed.
fn check() -> (IceAgent, Vec<u8>) {
	let config = IceConfig::new(IceMode::Lite, vec![server()], credentials(1), credentials(2), [3; 32]);
	let agent = IceAgent::new(START, config).unwrap();
	let config = IceConfig::new(
		IceMode::Controlling,
		vec![client(9)],
		credentials(2),
		credentials(1),
		[4; 32],
	);
	let mut peer = IceAgent::new(START, config).unwrap();
	peer.add_remote(server(), 1).unwrap();
	let mut out = [0; 200];
	let len = peer.poll(START, &mut out).unwrap().unwrap().len;
	(agent, out[..len].to_vec())
}

/// Frame a check and compare its CRC-32.
#[bench(setup = check, items = 1)]
fn stun_parse((_, request): &mut (IceAgent, Vec<u8>)) -> bool {
	StunMessage::parse(request).is_ok()
}

/// Authenticate a check, run the agent, and sign the answer.
#[bench(setup = check, items = 1)]
fn ice_answer((agent, request): &mut (IceAgent, Vec<u8>)) -> Option<usize> {
	let mut out = [0; 100];
	agent.handle(START, server(), client(9), request, &mut out).unwrap()
}

fn crowd(sessions: u16) -> IceMux {
	let mut mux = IceMux::new(NonZeroU32::new(sessions.into()).unwrap());
	for i in 0..sessions {
		let (session, local) = mux.insert([7; 23]).unwrap();
		let mut config = IceConfig::new(IceMode::Lite, vec![server()], local, credentials(2), [3; 32]);
		config.session = Some(session);
		let agent = IceAgent::new(START, config).unwrap();
		assert!(mux.learn(START, &agent, server(), client(10_000 + i)).unwrap());
	}
	mux
}

/// Find whose media packet this is.
#[bench(args = [16u16, 1024], setup = crowd, items = |_| 1)]
fn mux_media(mux: &mut IceMux) -> Option<IceSession> {
	mux.route(client(10_007), &[128, 96, 0, 1])
}

fn offer() -> Description {
	parse_offer(OFFER).unwrap()
}

#[bench(items = 1)]
fn sdp_parse() -> Description {
	offer()
}

#[bench(setup = offer, items = 1)]
fn sdp_write(offer: &mut Description) -> String {
	write_offer(offer).unwrap()
}

fn main() {
	swole::main();
}
