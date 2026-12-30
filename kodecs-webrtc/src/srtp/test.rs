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
