//! Fail allocations on the SRTP sender path. The first two SSRCs (media + RTX) use inline slots
//! with zero heap allocations; admitting a third SSRC under OOM returns `Error::Allocation`,
//! leaves viewer and sender sequence state unchanged, and leaves no plaintext readable in `out`.
use bytes::Bytes;
use kodecs_webrtc::{
	CodecPacket, Error, Header, RtpPacket, SharedRing, SrtpKey, SrtpProfile, SrtpReceiver, SrtpSender, Stream,
	rtx_decapsulate,
};
use std::{
	alloc::{GlobalAlloc, Layout, System},
	cell::Cell,
	num::{NonZeroU16, NonZeroUsize},
};

thread_local! {
	static REMAINING: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Failing;

// SAFETY: Every request is forwarded unchanged to System or fails with null, which GlobalAlloc
// permits. The default realloc routes through alloc, leaving the original block intact on failure.
unsafe impl GlobalAlloc for Failing {
	unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
		match REMAINING.get() {
			Some(0) => {
				REMAINING.set(None);
				return std::ptr::null_mut();
			}
			Some(left) => REMAINING.set(Some(left - 1)),
			None => {}
		}
		// SAFETY: Caller supplies a valid layout.
		unsafe { System.alloc(layout) }
	}

	unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
		// SAFETY: Every live allocation originated from System above.
		unsafe { System.dealloc(ptr, layout) }
	}
}

#[global_allocator]
static ALLOCATOR: Failing = Failing;

const PROFILES: [SrtpProfile; 2] = [SrtpProfile::AeadAes128Gcm, SrtpProfile::Aes128CmSha1_80];

fn make_key(profile: SrtpProfile) -> SrtpKey {
	let salt = if profile == SrtpProfile::AeadAes128Gcm { 12 } else { 14 };
	SrtpKey::new(profile, [0x33; 16], &[0x77; 14][..salt]).unwrap()
}

#[test]
fn srtp_fanout_oom_is_atomic_and_leaks_no_plaintext() {
	let secret = b"TOP_SECRET_OOM_FANOUT_PAYLOAD_9876543210";
	let contains_secret = |buf: &[u8]| buf.windows(8).any(|w| secret.windows(8).any(|s| s == w));

	for profile in PROFILES {
		let mut ring = SharedRing::new(NonZeroU16::new(4).unwrap()).unwrap();
		let mut viewer1 = ring
			.subscribe(
				Stream {
					ssrc: 1,
					payload_type: 96,
					first_sequence: 10,
				},
				Stream {
					ssrc: 2,
					payload_type: 97,
					first_sequence: 20,
				},
				0,
			)
			.unwrap();
		let mut viewer2 = ring
			.subscribe(
				Stream {
					ssrc: 3,
					payload_type: 96,
					first_sequence: 30,
				},
				Stream {
					ssrc: 4,
					payload_type: 97,
					first_sequence: 40,
				},
				0,
			)
			.unwrap();
		ring.push(CodecPacket {
			payload: Bytes::from_static(secret),
			marker: true,
			timestamp: 100,
		})
		.unwrap();

		let mut sender = SrtpSender::new(make_key(profile));
		let mut receiver = SrtpReceiver::new(make_key(profile), NonZeroUsize::new(8).unwrap());
		let mut out = [0x55u8; 128];

		// First two SSRCs (media + RTX) hit the inline slots with zero heap allocations.
		REMAINING.set(Some(0));
		let len = sender.send(&ring, &mut viewer1, 0, &[], &mut out).unwrap().unwrap();
		assert_eq!(REMAINING.take(), Some(0));
		let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
		assert_eq!(RtpPacket::parse(clear).unwrap().payload, secret);

		REMAINING.set(Some(0));
		let len = sender
			.retransmit(&ring, &mut viewer1, 10, 0, &[], &mut out)
			.unwrap()
			.unwrap();
		assert_eq!(REMAINING.take(), Some(0));
		let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
		assert_eq!(
			rtx_decapsulate(RtpPacket::parse(clear).unwrap().payload),
			Ok((10, &secret[..]))
		);

		// Third SSRC spills into SenderState::sources; OOM must fail cleanly without advancing
		// viewer2 or leaking plaintext into `out`.
		out.fill(0x55);
		REMAINING.set(Some(0));
		let res = sender.send(&ring, &mut viewer2, 0, &[], &mut out);
		assert_eq!(REMAINING.take(), None);
		assert_eq!(res, Err(Error::Allocation));
		assert!(!contains_secret(&out), "plaintext leaked on send OOM");

		// With allocation restored, viewer2 still sends sequence 30.
		let len = sender.send(&ring, &mut viewer2, 0, &[], &mut out).unwrap().unwrap();
		let clear = receiver.unprotect_rtp(&mut out[..len]).unwrap();
		let pkt = RtpPacket::parse(clear).unwrap();
		assert_eq!((pkt.header.ssrc, pkt.header.sequence), (3, 30));
		assert_eq!(pkt.payload, secret);

		// Fourth SSRC (RTX) under OOM: use a fresh sender whose two inline slots are occupied by
		// SSRCs 100 and 101 so SSRC 4 (viewer2's RTX) is guaranteed to trigger the first overflow
		// allocation on `SenderState::sources`.
		let mut rtx_sender = SrtpSender::new(make_key(profile));
		let mut rtx_receiver = SrtpReceiver::new(make_key(profile), NonZeroUsize::new(8).unwrap());
		for ssrc in [100u32, 101] {
			let mut buf = [0u8; 64];
			let len = RtpPacket::new(
				Header {
					marker: false,
					payload_type: 96,
					sequence: 1,
					timestamp: 0,
					ssrc,
				},
				b"pad",
			)
			.write(&mut buf)
			.unwrap();
			rtx_sender.protect_rtp(&mut buf, len).unwrap();
		}

		out.fill(0x55);
		REMAINING.set(Some(0));
		let res = rtx_sender.retransmit(&ring, &mut viewer2, 30, 0, &[], &mut out);
		assert_eq!(REMAINING.take(), None);
		assert_eq!(res, Err(Error::Allocation));
		assert!(!contains_secret(&out), "plaintext leaked on retransmit OOM");

		// Next valid retransmit still uses RTX sequence 40.
		let len = rtx_sender
			.retransmit(&ring, &mut viewer2, 30, 0, &[], &mut out)
			.unwrap()
			.unwrap();
		let clear = rtx_receiver.unprotect_rtp(&mut out[..len]).unwrap();
		let pkt = RtpPacket::parse(clear).unwrap();
		assert_eq!((pkt.header.ssrc, pkt.header.sequence), (4, 40));
		assert_eq!(rtx_decapsulate(pkt.payload), Ok((30, &secret[..])));
	}
}
