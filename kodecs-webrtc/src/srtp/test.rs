use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;

fn hex(text: &str) -> Vec<u8> {
	let digits: Vec<_> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
	digits
		.chunks(2)
		.map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
		.collect()
}

fn array<const N: usize>(text: &str) -> [u8; N] {
	hex(text).try_into().unwrap()
}

/// RFC 3711 appendix B.3.
#[test]
fn derives_the_rfc_3711_keys() {
	let schedule = api::schedule(array("0EC675AD498AFEEBB6960B3AABE6"), false);
	let prf = Aes128Enc::new(&array::<16>("E1F97A0D3E018BE0D64FA32C06DE4139").into());
	let stream = |counter, len| {
		let mut out = vec![0; len];
		keystream(&prf, counter).apply_keystream(&mut out);
		out
	};
	assert_eq!(stream(schedule.cipher, 16), hex("C61E7A93744F39EE10734AFE3FF7A087"));
	assert_eq!(stream(schedule.salt, 14), hex("30CBBC08863D8C85D49DB34A9AE1"));
	let auth = "CEBE321F6FF7716B6FD4AB49AF256A156D38BAA48F0A0ACF3C34E2359E6CDBCE
		E049646C43D9327AD175578EF72270986371C10C9A369AC2F94A8C5FBCDDDC25
		6D6E919A48B610EF17C2041E474035766B68642C59BBFC2F34DB60DBDFB2";
	assert_eq!(stream(schedule.auth, 94), hex(auth));
}

/// RFC 3711 appendix B.2, whose session salt and zero SSRC and index give this counter.
#[test]
fn runs_the_rfc_3711_key_stream() {
	let cipher = Aes128Enc::new(&array::<16>("2B7E151628AED2A6ABF7158809CF4F3C").into());
	let counter = api::counter(array("F0F1F2F3F4F5F6F7F8F9FAFBFCFD"), 0, 0);
	let mut out = [0; 48];
	keystream(&cipher, counter).apply_keystream(&mut out);
	let expected = "E03EAD0935C95E80E166B16DD92B4EB4D23513162B02D0F72A43A2FE4A5F97AB
		41E95B3BB0A2E8DD477901E4FCA894C0";
	assert_eq!(out[..], hex(expected));
}

/// RFC 7714 sections 16.1 and 17.1, which give the session key itself.
#[test]
fn seals_the_rfc_7714_packets() {
	let profile = SrtpProfile::AeadAes128Gcm;
	let mut salt = [0; 14];
	salt[..12].copy_from_slice(b"Quid pro quo");
	let keys = Keys::new(profile, std::array::from_fn(|i| i as u8), [0; 20], salt);
	let rtp = "8040f17b 8041f8d3 5501a0b2 47616c6c 69612065 7374206f 6d6e6973 20646976
		69736120 696e2070 61727465 73207472 6573";
	let srtp = "8040f17b 8041f8d3 5501a0b2 f24de3a3 fb34de6c acba861c 9d7e4bca be633bd5
		0d294e6f 42a5f47a 51c7d19b 36de3adf 8833899d 7f27beb1 6a9152cf 765ee439 0cce";
	let rtcp = "81c8000d 4d617273 4e545031 4e545032 52545020 0000042a 0000e930 4c756e61
		deadbeef deadbeef deadbeef deadbeef deadbeef";
	let srtcp = "81c8000d 4d617273 63e94885 dcdab67c a727d766 2f6b7e99 7ff5c0f7 6c06f32d
		c676a5f1 730d6fda 4ce09b46 86303ded 0bb9275b c84aa458 96cf4d2f c5abf872 45d9eade 800005d4";
	for (clear, sealed, index, control) in [(rtp, srtp, 0xf17b, false), (rtcp, srtcp, 0x5d4, true)] {
		let (clear, sealed) = (hex(clear), hex(sealed));
		let mut data = clear.clone();
		data.resize(sealed.len(), 0);
		let at = api::seal_layout(&clear, data.len(), profile, control, 0).unwrap();
		assert_eq!(at.len, sealed.len());
		if control {
			data[at.word..at.mki].copy_from_slice(&api::write_word(index as u32).unwrap().0);
		}
		keys.seal(&mut data, &at, index).unwrap();
		assert_eq!(data, sealed);
		assert_eq!(api::open_layout(&data, profile, control, 0), Ok(at));
		keys.open(&mut data, &at, index).unwrap();
		assert_eq!(data[..at.end], clear);
	}
}

/// Every index that arrived, and the window's answer for any other.
#[derive(Default)]
struct Reference(BTreeSet<u64>);

impl Reference {
	fn check(&self, index: u64) -> Result<(), Error> {
		let last = self.0.last().copied().unwrap_or(0);
		// The window ends on the 64 indices that hold the highest, and starts 16 such words back.
		let old = !self.0.is_empty() && index / 64 + 16 <= last / 64;
		if old || self.0.contains(&index) {
			Err(Error::Replay)
		} else {
			Ok(())
		}
	}
}

proptest! {
	#[test]
	fn window_matches_every_index_seen(
		start in prop_oneof![0u64..3000, 0xffff_ffff_0000u64..0xffff_ffff_f000],
		steps in prop::collection::vec(prop_oneof![-1100i64..1100, -3i64..4, Just(70_000)], 1..200),
	) {
		let mut window = Window::new();
		let mut reference = Reference::default();
		let mut at = start;
		for step in steps {
			at = at.saturating_add_signed(step).min(0xffff_ffff_ffff);
			prop_assert_eq!(window.check(at), reference.check(at));
			if window.check(at).is_ok() {
				window.accept(at);
				reference.0.insert(at);
				prop_assert_eq!(window.check(at), Err(Error::Replay));
			}
		}
	}

	/// The guess is the index with that sequence number nearest the highest, which holds for any
	/// packet less than half a cycle away.
	#[test]
	fn estimates_the_nearest_index(last in 0u64..0x1_0000_0000_0000, step in -32767i64..32768) {
		let mut window = Window::new();
		window.accept(last);
		let index = last.checked_add_signed(step);
		let sequence = (last as u16).wrapping_add(step as u16);
		match index {
			Some(index) if index < 1 << 48 => prop_assert_eq!(window.estimate(sequence), Ok(index)),
			_ => prop_assert!(window.estimate(sequence).is_err()),
		}
	}
}

#[test]
fn indices_run_out() {
	assert_eq!(api::follow(None, 65535), Ok(65535));
	assert_eq!(api::follow(Some(65535), 0), Ok(65536));
	assert_eq!(api::follow(Some(5), 5), Err(Error::Sequence));
	assert_eq!(api::follow(Some(5), 4), Err(Error::Sequence));
	assert_eq!(api::follow(Some(0), 32767), Ok(32767));
	assert_eq!(api::follow(Some(0), 32768), Err(Error::Sequence));
	assert_eq!(api::follow(Some((1 << 48) - 1), 0), Err(Error::Exhausted));
	assert_eq!(api::write_word(0x7fff_ffff).unwrap().0, [0xff; 4]);
	assert_eq!(api::write_word(0x8000_0000), Err(Error::Exhausted));
	assert_eq!(api::read_word(&[0, 0, 0, 1]), Err(Error::Rtcp));
}

/// Independent Rust reference for the previous SharedRing + ViewerCursor + SrtpSender logic.
struct RefSender {
	profile: SrtpProfile,
	rtp: Keys,
	rtcp: Keys,
	identifier: Vec<u8>,
	sources: Vec<(u32, u64)>,
	control: u32,
}

impl RefSender {
	fn new(key: SrtpKey) -> Self {
		Self {
			profile: key.profile,
			rtp: Keys::derive(&key, false),
			rtcp: Keys::derive(&key, true),
			identifier: key.identifier,
			sources: Vec::new(),
			control: 0,
		}
	}

	fn protect_rtp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let clear = buffer.get(..len).ok_or(Error::Short)?;
		let at = api::seal_layout(clear, buffer.len(), self.profile, false, self.identifier.len())?;
		let place = self.sources.iter().position(|source| source.0 == at.ssrc);
		let index = api::follow(place.map(|i| self.sources[i].1), api::sequence(clear)?)?;
		buffer[at.mki..at.mki_end].copy_from_slice(&self.identifier);
		self.rtp.seal(buffer, &at, index)?;
		match place {
			Some(i) => self.sources[i].1 = index,
			None => self.sources.push((at.ssrc, index)),
		}
		Ok(at.len)
	}

	fn protect_rtcp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let clear = buffer.get(..len).ok_or(Error::Short)?;
		let at = api::seal_layout(clear, buffer.len(), self.profile, true, self.identifier.len())?;
		let (word, next) = api::write_word(self.control)?;
		buffer[at.word..at.mki].copy_from_slice(&word);
		buffer[at.mki..at.mki_end].copy_from_slice(&self.identifier);
		self.rtcp.seal(buffer, &at, self.control.into())?;
		self.control = next;
		Ok(at.len)
	}
}

struct RefRing {
	capacity: u16,
	slots: Vec<Option<(Vec<u8>, u32, bool)>>,
	next: u64,
}

struct RefViewer {
	media: crate::Stream,
	rtx: crate::Stream,
	next: u64,
	first: u64,
	offset: u16,
	time_offset: u32,
}

impl RefRing {
	fn new(capacity: u16) -> Self {
		Self {
			capacity,
			slots: vec![None; capacity as usize],
			next: 0,
		}
	}

	fn push(&mut self, payload: Vec<u8>, timestamp: u32, marker: bool) -> Result<(), Error> {
		if payload.is_empty() || payload.len() > 65535 - 14 {
			return Err(Error::Limit);
		}
		let next = self.next.checked_add(1).ok_or(Error::Exhausted)?;
		self.slots[(self.next % u64::from(self.capacity)) as usize] = Some((payload, timestamp, marker));
		self.next = next;
		Ok(())
	}

	fn oldest(&self) -> u64 {
		self.next.saturating_sub(u64::from(self.capacity))
	}

	fn get(&self, index: u64) -> Result<&(Vec<u8>, u32, bool), Error> {
		if index < self.oldest() || index >= self.next {
			return Err(Error::Sequence);
		}
		self.slots[(index % u64::from(self.capacity)) as usize]
			.as_ref()
			.ok_or(Error::Sequence)
	}

	fn subscribe(&self, media: crate::Stream, rtx: crate::Stream, time_offset: u32) -> RefViewer {
		RefViewer {
			media,
			rtx,
			next: self.next,
			first: self.next,
			offset: media.first_sequence.wrapping_sub(self.next as u16),
			time_offset,
		}
	}
}

impl RefViewer {
	fn resubscribe(&mut self, ring: &RefRing) {
		let seq = (self.next as u16).wrapping_add(self.offset);
		self.offset = seq.wrapping_sub(ring.next as u16);
		self.next = ring.next;
		self.first = ring.next;
	}

	fn send(&mut self, ring: &RefRing, sender: &mut RefSender, out: &mut [u8]) -> Result<Option<usize>, Error> {
		if self.next == ring.next {
			return Ok(None);
		}
		let (payload, timestamp, marker) = ring.get(self.next)?;
		let header = crate::Header {
			marker: *marker,
			payload_type: self.media.payload_type,
			ssrc: self.media.ssrc,
			sequence: (self.next as u16).wrapping_add(self.offset),
			timestamp: timestamp.wrapping_add(self.time_offset),
		};
		let len = crate::RtpPacket::new(header, payload).write(out)?;
		let sealed = sender.protect_rtp(out, len)?;
		self.next += 1;
		Ok(Some(sealed))
	}

	fn retransmit(
		&mut self,
		ring: &RefRing,
		sender: &mut RefSender,
		sequence: u16,
		out: &mut [u8],
	) -> Result<Option<usize>, Error> {
		let floor = self.first.max(ring.oldest());
		let Some(last) = self.next.checked_sub(1) else {
			return Ok(None);
		};
		let age = (last as u16).wrapping_add(self.offset).wrapping_sub(sequence);
		let Some(index) = last.checked_sub(u64::from(age)) else {
			return Ok(None);
		};
		if index < floor || age >= 32768 {
			return Ok(None);
		}
		let (payload, timestamp, marker) = ring.get(index)?;
		let header = crate::Header {
			marker: *marker,
			payload_type: self.rtx.payload_type,
			ssrc: self.rtx.ssrc,
			sequence: self.rtx.first_sequence,
			timestamp: timestamp.wrapping_add(self.time_offset),
		};
		let mut rtx_payload = Vec::with_capacity(2 + payload.len());
		rtx_payload.extend_from_slice(&sequence.to_be_bytes());
		rtx_payload.extend_from_slice(payload);
		let len = crate::RtpPacket::new(header, &rtx_payload).write(out)?;
		let sealed = sender.protect_rtp(out, len)?;
		self.rtx.first_sequence = self.rtx.first_sequence.wrapping_add(1);
		Ok(Some(sealed))
	}
}

#[derive(Clone, Debug)]
enum FanoutOp {
	Push { len: u8, ts: u32, marker: bool },
	Send { room: u16 },
	Retransmit { delta: u8, room: u16 },
	Resubscribe,
	Rtcp { room: u16 },
}

fn fanout_op() -> impl Strategy<Value = FanoutOp> {
	prop_oneof![
		(1u8..64, any::<u32>(), any::<bool>()).prop_map(|(len, ts, marker)| FanoutOp::Push { len, ts, marker }),
		(0u16..140).prop_map(|room| FanoutOp::Send { room }),
		(0u8..10, 0u16..140).prop_map(|(delta, room)| FanoutOp::Retransmit { delta, room }),
		Just(FanoutOp::Resubscribe),
		(0u16..80).prop_map(|room| FanoutOp::Rtcp { room }),
	]
}

proptest! {
	/// Compare Rattle RingState + ViewerState + SenderState bit-for-bit against the independent
	/// Rust reference across seeded histories of pushes, sends, retransmits, skips, short buffers,
	/// RTCP sends, both SRTP profiles, and optional MKI.
	#[test]
	fn fanout_and_sender_match_rust_oracle(
		profile_idx in 0usize..2,
		mki in prop::collection::vec(any::<u8>(), 0..5),
		capacity in 1u16..8,
		first_seq in 65530u16..=65535,
		rtx_seq in 65530u16..=65535,
		time_offset in any::<u32>(),
		ops in prop::collection::vec(fanout_op(), 1..80),
	) {
		let profile = [SrtpProfile::AeadAes128Gcm, SrtpProfile::Aes128CmSha1_80][profile_idx];
		let salt_len = if profile == SrtpProfile::AeadAes128Gcm { 12 } else { 14 };
		let make_key = || SrtpKey::new(profile, [9; 16], &[4; 14][..salt_len]).unwrap().with_identifier(&mki).unwrap();
		let media = crate::Stream { ssrc: 0x1111_2222, payload_type: 96, first_sequence: first_seq };
		let rtx = crate::Stream { ssrc: 0x3333_4444, payload_type: 97, first_sequence: rtx_seq };

		let mut ring = SharedRing::new(std::num::NonZeroU16::new(capacity).unwrap()).unwrap();
		let mut viewer = ring.subscribe(media, rtx, time_offset).unwrap();
		let mut sender = SrtpSender::new(make_key());
		let mut receiver = SrtpReceiver::new(make_key(), NonZeroUsize::new(4).unwrap());

		let mut ref_ring = RefRing::new(capacity);
		let mut ref_viewer = ref_ring.subscribe(media, rtx, time_offset);
		let mut ref_sender = RefSender::new(make_key());

		let mut next_byte = 0u8;
		for op in ops {
			match op {
				FanoutOp::Push { len, ts, marker } => {
					let payload = vec![next_byte; len as usize];
					next_byte = next_byte.wrapping_add(1);
					let r1 = ring.push(crate::CodecPacket {
						payload: bytes::Bytes::from(payload.clone()),
						marker,
						timestamp: ts,
					});
					let r2 = ref_ring.push(payload, ts, marker);
					prop_assert_eq!(r1, r2);
					prop_assert_eq!(ring.len(), ref_ring.next.min(u64::from(capacity)) as usize);
					prop_assert_eq!(ring.is_empty(), ref_ring.next == 0);
				}
				FanoutOp::Send { room } => {
					let mut actual = vec![0xaa; room as usize];
					let mut expected = vec![0xaa; room as usize];
					let r1 = sender.send(&ring, &mut viewer, 0, &[], &mut actual);
					let r2 = ref_viewer.send(&ref_ring, &mut ref_sender, &mut expected);
					prop_assert_eq!(r1, r2);
					if let Ok(Some(n)) = r1 {
						prop_assert_eq!(&actual[..n], &expected[..n]);
						let opened = receiver.unprotect_rtp(&mut actual[..n]);
						prop_assert!(opened.is_ok());
					}
				}
				FanoutOp::Retransmit { delta, room } => {
					let seq = first_seq.wrapping_add(u16::from(delta));
					let mut actual = vec![0xbb; room as usize];
					let mut expected = vec![0xbb; room as usize];
					let r1 = sender.retransmit(&ring, &mut viewer, seq, 0, &[], &mut actual);
					let r2 = ref_viewer.retransmit(&ref_ring, &mut ref_sender, seq, &mut expected);
					prop_assert_eq!(r1, r2);
					if let Ok(Some(n)) = r1 {
						prop_assert_eq!(&actual[..n], &expected[..n]);
						let opened = receiver.unprotect_rtp(&mut actual[..n]);
						prop_assert!(opened.is_ok());
					}
				}
				FanoutOp::Resubscribe => {
					viewer.resubscribe(&ring).unwrap();
					ref_viewer.resubscribe(&ref_ring);
				}
				FanoutOp::Rtcp { room } => {
					let mut actual = vec![0; (room as usize).max(12)];
					actual[..12].copy_from_slice(&[0x81, 206, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2]);
					actual.truncate(room as usize);
					let mut expected = actual.clone();
					let clear_len = 12.min(actual.len());
					let r1 = sender.protect_rtcp(&mut actual, clear_len);
					let r2 = ref_sender.protect_rtcp(&mut expected, clear_len);
					prop_assert_eq!(r1, r2);
					if let Ok(n) = r1 {
						prop_assert_eq!(&actual[..n], &expected[..n]);
						let opened = receiver.unprotect_rtcp(&mut actual[..n]);
						prop_assert!(opened.is_ok());
					}
				}
			}
		}
	}
}
