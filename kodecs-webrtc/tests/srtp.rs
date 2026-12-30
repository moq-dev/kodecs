//! SRTP through its public API: published packets, hostile input, and an exhaustive model of loss,
//! reordering and replay across the rollover.
#![forbid(unsafe_code)]
use bytes::Bytes;
use klaw::{Disabled, History, ReplayCx};
use kodecs_webrtc::*;
use proptest::prelude::*;
use std::{
	collections::{BTreeSet, VecDeque},
	num::{NonZeroU16, NonZeroUsize},
};

const PROFILES: [SrtpProfile; 2] = [SrtpProfile::AeadAes128Gcm, SrtpProfile::Aes128CmSha1_80];

fn key(profile: SrtpProfile) -> SrtpKey {
	let salt = if profile == SrtpProfile::AeadAes128Gcm { 12 } else { 14 };
	SrtpKey::new(profile, [5; 16], &[6; 14][..salt]).unwrap()
}

fn pair(profile: SrtpProfile) -> (SrtpSender, SrtpReceiver) {
	let limit = NonZeroUsize::new(2).unwrap();
	(SrtpSender::new(key(profile)), SrtpReceiver::new(key(profile), limit))
}

fn seal(sender: &mut SrtpSender, ssrc: u32, sequence: u16, payload: &[u8]) -> Result<Vec<u8>, Error> {
	let header = Header {
		marker: false,
		payload_type: 96,
		sequence,
		timestamp: 0,
		ssrc,
	};
	let mut out = vec![0; 1500];
	let len = RtpPacket::new(header, payload).write(&mut out)?;
	let len = sender.protect_rtp(&mut out, len)?;
	out.truncate(len);
	Ok(out)
}

/// The packets libsrtp checks itself against, under the master key of RFC 3711 appendix B.3.
#[test]
fn matches_libsrtp() {
	let master = [
		0xe1, 0xf9, 0x7a, 0x0d, 0x3e, 0x01, 0x8b, 0xe0, 0xd6, 0x4f, 0xa3, 0x2c, 0x06, 0xde, 0x41, 0x39,
	];
	let salt = [
		0x0e, 0xc6, 0x75, 0xad, 0x49, 0x8a, 0xfe, 0xeb, 0xb6, 0x96, 0x0b, 0x3a, 0xab, 0xe6,
	];
	let key = || SrtpKey::new(SrtpProfile::Aes128CmSha1_80, master, &salt).unwrap();
	let mut sender = SrtpSender::new(key());
	let mut receiver = SrtpReceiver::new(key(), NonZeroUsize::MIN);
	let mut rtp = [0xab; 38];
	rtp[..12].copy_from_slice(&[0x80, 0x0f, 0x12, 0x34, 0xde, 0xca, 0xfb, 0xad, 0xca, 0xfe, 0xba, 0xbe]);
	assert_eq!(sender.protect_rtp(&mut rtp, 28), Ok(38));
	assert_eq!(
		rtp[12..],
		[
			0x4e, 0x55, 0xdc, 0x4c, 0xe7, 0x99, 0x78, 0xd8, 0x8c, 0xa4, 0xd2, 0x15, 0x94, 0x9d, 0x24, 0x02, 0xb7, 0x8d,
			0x6a, 0xcc, 0x99, 0xea, 0x17, 0x9b, 0x8d, 0xbb,
		]
	);
	assert_eq!(receiver.unprotect_rtp(&mut rtp).unwrap()[12..], [0xab; 16]);
	let clear = [&[0x81, 0xc8, 0, 0x0b, 0xca, 0xfe, 0xba, 0xbe][..], &[0xab; 30]].concat();
	// libsrtp counts from one.
	sender.protect_rtcp(&mut clear.clone(), 24).unwrap();
	let mut rtcp = clear.clone();
	assert_eq!(sender.protect_rtcp(&mut rtcp, 24), Ok(38));
	assert_eq!(
		rtcp[8..],
		[
			0x71, 0x28, 0x03, 0x5b, 0xe4, 0x87, 0xb9, 0xbd, 0xbe, 0xf8, 0x90, 0x41, 0xf9, 0x77, 0xa5, 0xa8, 0x80, 0, 0,
			1, 0x99, 0x3e, 0x08, 0xcd, 0x54, 0xd6, 0xc1, 0x23, 0x07, 0x98,
		]
	);
	assert_eq!(receiver.unprotect_rtcp(&mut rtcp).unwrap(), &clear[..24]);
}

proptest! {
	/// Any changed bit, or cut, is noticed, and does not keep the real packet out.
	#[test]
	fn rejects_altered_packets(
		payload in prop::collection::vec(any::<u8>(), 0..100),
		rtcp in any::<bool>(),
		identifier in prop::collection::vec(any::<u8>(), 0..5),
		bit in any::<prop::sample::Index>(),
	) {
		for profile in PROFILES {
			let key = || key(profile).with_identifier(&identifier).unwrap();
			let mut sender = SrtpSender::new(key());
			let mut receiver = SrtpReceiver::new(key(), NonZeroUsize::MIN);
			let mut clear = vec![0x80, if rtcp { 200 } else { 96 }, 0, 7, 1, 2, 3, 4, 5, 6, 7, 8];
			clear.extend(&payload);
			let mut sealed = clear.clone();
			sealed.resize(clear.len() + 40, 0);
			let len = if rtcp { SrtpSender::protect_rtcp } else { SrtpSender::protect_rtp };
			let len = len(&mut sender, &mut sealed, clear.len()).unwrap();
			sealed.truncate(len);
			let mut open = |data: &mut [u8]| {
				let open = if rtcp { SrtpReceiver::unprotect_rtcp } else { SrtpReceiver::unprotect_rtp };
				open(&mut receiver, data).map(<[u8]>::to_vec)
			};
			let bit = bit.index(len * 8);
			let mut altered = sealed.clone();
			altered[bit / 8] ^= 1 << (bit % 8);
			prop_assert!(open(&mut altered).is_err());
			prop_assert!(open(&mut sealed.clone()[..bit / 8]).is_err());
			prop_assert_eq!(open(&mut sealed.clone()), Ok(clear));
			prop_assert_eq!(open(&mut sealed), Err(Error::Replay));
		}
	}
}

#[test]
fn never_repeats_a_nonce() {
	for profile in PROFILES {
		let (mut sender, mut receiver) = pair(profile);
		let mut first = seal(&mut sender, 1, 10, b"a").unwrap();
		assert_eq!(seal(&mut sender, 1, 10, b"b"), Err(Error::Sequence));
		assert_eq!(seal(&mut sender, 1, 9, b"b"), Err(Error::Sequence));
		// Another source has indices of its own.
		assert!(seal(&mut sender, 2, 9, b"b").is_ok());
		// A buffer without room uses up no index.
		let mut short = [&[0x80, 96, 0, 11, 0, 0, 0, 0, 0, 0, 0, 1, 7][..], &[0; 9]].concat();
		let before = short.clone();
		assert_eq!(sender.protect_rtp(&mut short, 13), Err(Error::Short));
		assert_eq!(short, before);
		assert!(seal(&mut sender, 1, 11, b"c").is_ok());
		receiver.unprotect_rtp(&mut first).unwrap();
	}
}

/// Strangers cannot fill the table, and the peer only up to the limit.
#[test]
fn bounds_the_sources() {
	let (mut sender, mut receiver) = pair(SrtpProfile::AeadAes128Gcm);
	for ssrc in 10..20 {
		let mut forged = seal(&mut sender, ssrc, 0, b"x").unwrap();
		*forged.last_mut().unwrap() ^= 1;
		assert_eq!(receiver.unprotect_rtp(&mut forged), Err(Error::Authentication));
	}
	for ssrc in 1..3 {
		let mut packet = seal(&mut sender, ssrc, 0, b"x").unwrap();
		assert!(receiver.unprotect_rtp(&mut packet).is_ok());
	}
	let mut third = seal(&mut sender, 3, 0, b"x").unwrap();
	assert_eq!(receiver.unprotect_rtp(&mut third), Err(Error::Limit));
}

#[test]
fn seals_from_the_shared_ring() {
	let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
	let stream = |ssrc, payload_type| Stream {
		ssrc,
		payload_type,
		first_sequence: 65535,
	};
	for profile in PROFILES {
		let (mut sender, mut receiver) = pair(profile);
		let mut viewer = ring.subscribe(stream(1, 96), stream(2, 97), 5).unwrap();
		let mut out = [0; 100];
		assert_eq!(sender.send(&ring, &mut viewer, 0, &[], &mut out), Ok(None));
		for byte in 0..2 {
			let payload = Bytes::from(vec![byte; 30]);
			ring.push(CodecPacket {
				payload,
				marker: true,
				timestamp: 1,
			})
			.unwrap();
		}
		// Room for the packet, but not for its tag, consumes nothing.
		assert_eq!(
			sender.send(&ring, &mut viewer, 0, &[], &mut out[..45]),
			Err(Error::Short)
		);
		for (byte, sequence) in [(0, 65535), (1, 0)] {
			let len = sender.send(&ring, &mut viewer, 0, &[], &mut out).unwrap().unwrap();
			let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
			let packet = RtpPacket::parse(clear).unwrap();
			assert_eq!((packet.header.sequence, packet.header.timestamp), (sequence, 6));
			assert_eq!(packet.payload, [byte; 30]);
		}
		assert_eq!(
			sender.retransmit(&ring, &mut viewer, 0, 0, &[], &mut out[..47]),
			Err(Error::Short)
		);
		for expected in [65535, 0] {
			let len = sender
				.retransmit(&ring, &mut viewer, 0, 0, &[], &mut out)
				.unwrap()
				.unwrap();
			let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
			let packet = RtpPacket::parse(clear).unwrap();
			assert_eq!((packet.header.ssrc, packet.header.sequence), (2, expected));
			assert_eq!(rtx_decapsulate(packet.payload), Ok((0, &[1; 30][..])));
		}
		assert_eq!(sender.retransmit(&ring, &mut viewer, 9, 0, &[], &mut out), Ok(None));
	}
}

#[test]
fn demux_ranges() {
	for first in 0..=255 {
		let expected = match first {
			0..=3 => Some(Protocol::Stun),
			20..=63 => Some(Protocol::Dtls),
			128..=191 => Some(Protocol::Rtp),
			_ => None,
		};
		assert_eq!(demux(&[first, 96]), expected);
	}
	for second in 0..=255 {
		let rtcp = (192..=223).contains(&second);
		let expected = if rtcp { Protocol::Rtcp } else { Protocol::Rtp };
		assert_eq!(demux(&[0x80, second]), Some(expected));
	}
	assert_eq!(demux(&[]), None);
	assert_eq!(demux(&[0x80]), None);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
	Send,
	/// Send past a gap of nearly half a cycle.
	Skip,
	Lose,
	DeliverFirst,
	DeliverLast,
	/// Deliver the latest packet that already arrived.
	Replay,
	/// A packet with a plausible header and no valid tag.
	Forge,
}

struct Flight(SrtpProfile);

#[derive(Debug, Default)]
struct Seen {
	rolled: bool,
	/// A packet from before the rollover arrived after one from beyond it.
	late: bool,
}

impl History for Flight {
	type Event = Event;
	type Observation = Seen;

	fn events(&self, _: &[Event], _: &Seen, out: &mut Vec<Event>) {
		out.extend([
			Event::Send,
			Event::Skip,
			Event::Lose,
			Event::DeliverFirst,
			Event::DeliverLast,
			Event::Replay,
			Event::Forge,
		]);
	}

	fn replay(&self, history: &[Event], cx: &mut ReplayCx) -> Result<Seen, Disabled> {
		let (mut sender, mut receiver) = pair(self.0);
		let mut seen = Seen::default();
		// Unwrapped indices, as neither side sees them.
		let mut next = 65534u64;
		let mut flight = VecDeque::new();
		let mut arrived = BTreeSet::new();
		let mut last = None;
		for event in history {
			match event {
				Event::Send | Event::Skip => {
					if *event == Event::Skip {
						// A source's first packet has no rollover, whatever its number.
						if next == 65534 {
							return Err(Disabled);
						}
						next += 32000;
					}
					let packet = seal(&mut sender, 1, next as u16, &next.to_be_bytes()).unwrap();
					flight.push_back((next, packet));
					next += 1;
				}
				Event::Lose => {
					flight.pop_front().ok_or(Disabled)?;
				}
				Event::DeliverFirst | Event::DeliverLast => {
					let taken = if *event == Event::DeliverFirst {
						flight.pop_front()
					} else {
						flight.pop_back()
					};
					let (index, packet) = taken.ok_or(Disabled)?;
					let highest = arrived.last().copied();
					// The receiver starts at rollover zero, and guesses within half a cycle.
					let near = highest.map_or(index < 65536, |highest: u64| index.abs_diff(highest) < 32768);
					let held = highest.is_none_or(|highest| index / 64 + 16 > highest / 64);
					let result = receiver
						.unprotect_rtp(&mut packet.clone())
						.map(|data| data[12..].to_vec());
					let expected = (near && held).then(|| index.to_be_bytes().to_vec());
					cx.require(result.ok() == expected, "a packet opens exactly when it can be placed");
					if near && held {
						seen.late |= index < 65536 && highest.is_some_and(|highest| highest >= 65536);
						seen.rolled |= index >= 65536;
						arrived.insert(index);
						last = Some(packet);
					}
				}
				Event::Replay => {
					let mut packet = last.clone().ok_or(Disabled)?;
					cx.require(receiver.unprotect_rtp(&mut packet).is_err(), "no packet opens twice");
				}
				Event::Forge => {
					let mut packet = [&[0x80, 96, 0x7f, 0, 0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 24]].concat();
					let error = receiver.unprotect_rtp(&mut packet);
					cx.require(error.is_err(), "no forgery opens");
				}
			}
		}
		Ok(seen)
	}
}

#[test]
fn klaw_checks_replay_and_rollover() {
	for profile in PROFILES {
		klaw::history(Flight(profile))
			.up_to(6)
			.cover("rolled over", |_, seen| seen.rolled)
			.cover("late across the rollover", |_, seen| seen.late)
			.check()
			.unwrap();
	}
}
