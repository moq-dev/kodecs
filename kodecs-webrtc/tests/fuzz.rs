#![forbid(unsafe_code)]

#[cfg(feature = "session")]
#[path = "support/session.rs"]
mod session;
mod support;
use std::path::Path;
use support::{
	agent::{webrtc_ice, webrtc_mux},
	webrtc_codec, webrtc_demux, webrtc_rtcp, webrtc_rtp, webrtc_sdp, webrtc_srtp, webrtc_stun,
};

#[test]
fn seeds() {
	assert!(webrtc_rtp(&[128, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0xf8]));
	assert!(!webrtc_rtp(&[128, 96]));
	assert!(webrtc_rtcp(&[0x81, 206, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]));
	assert!(!webrtc_rtcp(&[0x81, 206, 0, 2]));
	// One unit across two packets for each codec that fragments.
	assert!(webrtc_codec(&[0, 3, 124, 133, 129, 3, 124, 69, 2]));
	assert!(webrtc_codec(&[1, 4, 98, 1, 147, 135, 4, 98, 1, 83, 4]));
	assert!(webrtc_codec(&[2, 1, 0xf8]));
	assert!(webrtc_codec(&[3, 2, 0x10, 1, 2, 0, 2]));
	assert!(webrtc_codec(&[4, 2, 0x08, 1, 2, 0x04, 2]));
	assert!(webrtc_codec(&[5, 3, 0x50, 0x30, 1, 2, 0x90, 2]));
	assert!(webrtc_stun(&[
		0, 1, 0, 4, 0x21, 0x12, 0xa4, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0, 0x25, 0, 0
	]));
	assert!(!webrtc_stun(&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]));
	assert!(webrtc_sdp(include_bytes!("data/offers/firefox-162-whip.sdp")));
	assert!(!webrtc_sdp(b"v=0"));
	assert!(webrtc_demux(&[0x81, 206, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]));
	assert!(!webrtc_demux(&[64]));
	for config in [0, 1, 0xe0, 0xe1] {
		assert!(webrtc_srtp(&[config, 128, 96, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0xf8]));
		assert!(!webrtc_srtp(&[config, 128, 96]));
	}
	// A request that nominates, its check, the answer to that, and what a stranger sends.
	assert!(webrtc_ice(&[0, 2, 5, 5, 6, 0, 3, 5, 0, 5, 5, 2, 0, 1, 0, 200, 9, 6, 0]));
	// More checks than one request pays for are never sent.
	assert!(!webrtc_ice(&[0, 2, 5, 5, 6, 0, 0, 0, 255, 6, 0, 0, 0, 255, 6, 0]));
	assert!(!webrtc_ice(&[1, 1, 5, 6, 0]));
	// Two sessions hear from one address, and then the second one proves its peer is there.
	assert!(webrtc_mux(&[0, 0, 0, 0, 2, 3, 8, 3, 9, 3, 8, 3, 1, 0, 5, 3]));
	assert!(!webrtc_mux(&[0, 0, 0, 0, 2, 3, 8, 3]));
	// Past 16 addresses, the oldest that proved nothing makes room.
	let mut full = vec![0, 0, 3, 0, 2, 0];
	full.extend((1..24).flat_map(|address| [2, address]));
	assert!(!webrtc_mux(&full));
	// A start without its end.
	assert!(!webrtc_codec(&[0, 3, 124, 133, 129]));
}

/// A forged fatal alert in the plaintext format, before and after the handshake.
#[cfg(feature = "session")]
#[test]
fn session_seeds() {
	let alert = [21, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 9, 0, 2, 2, 40];
	for config in 0..4 {
		for side in [0, 0x80] {
			let input = [&[config, side, 30], &alert[..], &[side | 7, 20, side | 2, 0]].concat();
			assert_eq!(session::webrtc_session(&input), config & 1 == 1);
		}
	}
}

#[test]
fn regressions() {
	let root = Path::new("fuzz/regressions");
	if !root.try_exists().unwrap() {
		return;
	}
	for dir in root.read_dir().unwrap() {
		let dir = dir.unwrap();
		let target = match dir.file_name().to_str().unwrap() {
			"webrtc_rtp" => webrtc_rtp,
			"webrtc_rtcp" => webrtc_rtcp,
			"webrtc_demux" => webrtc_demux,
			"webrtc_srtp" => webrtc_srtp,
			"webrtc_codec" => webrtc_codec,
			"webrtc_stun" => webrtc_stun,
			"webrtc_sdp" => webrtc_sdp,
			"webrtc_ice" => webrtc_ice,
			"webrtc_mux" => webrtc_mux,
			#[cfg(feature = "session")]
			"webrtc_session" => session::webrtc_session,
			#[cfg(not(feature = "session"))]
			"webrtc_session" => continue,
			name => panic!("unknown target {name}"),
		};
		for file in dir.path().read_dir().unwrap() {
			let path = file.unwrap().path();
			println!("replaying {}", path.display());
			target(&std::fs::read(path).unwrap());
		}
	}
}
