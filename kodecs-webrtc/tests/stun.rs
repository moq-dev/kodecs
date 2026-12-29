//! The RFC 5769 vectors, and messages against a second CRC and a second reading of the format.
#![forbid(unsafe_code)]
use kodecs_webrtc::{Address, Binding, Class, Error, Role, StunMessage, write_stun};
use proptest::prelude::*;
use std::net::SocketAddr;

const PASSWORD: &[u8] = b"VOkJxbRl1RmTxUk/WvJxBt";
const ID: [u8; 12] = [0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae];

fn hex(text: &str) -> Vec<u8> {
	let digits: String = text.split_whitespace().collect();
	let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
	assert!(rest.is_empty());
	pairs
		.iter()
		.map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
		.collect()
}

/// Section 2.1.
fn request() -> Vec<u8> {
	hex("00010058 2112a442 b7e7a701 bc34d686 fa87dfae
		80220010 5354554e 20746573 7420636c 69656e74
		00240004 6e0001ff
		80290008 932ff9b1 51263b36
		00060009 6576746a 3a683676 59202020
		00080014 9aeaa70c bfd8cb56 781ef2b5 b2d3f249 c1b571a2
		80280004 e57a3bcf")
}

/// Section 2.2.
fn response_v4() -> Vec<u8> {
	hex("0101003c 2112a442 b7e7a701 bc34d686 fa87dfae
		8022000b 74657374 20766563 746f7220
		00200008 0001a147 e112a643
		00080014 2b91f599 fd9e90c3 8c7489f9 2af9ba53 f06be7d7
		80280004 c07d4c96")
}

/// Section 2.3.
fn response_v6() -> Vec<u8> {
	hex("01010048 2112a442 b7e7a701 bc34d686 fa87dfae
		8022000b 74657374 20766563 746f7220
		00200014 0002a147 0113a9fa a5d3f179 bc25f4b5 bed2b9d9
		00080014 a382954e 4be67bf1 1784c97c 8292c275 bfe3ed41
		80280004 c8fb0b4c")
}

/// Section 2.4, with the long-term key MD5(username ":" realm ":" password) worked out.
fn long_term() -> (Vec<u8>, Vec<u8>) {
	let data = hex("00010060 2112a442 78ad3433 c6ad72c0 29da412e
		00060012 e3839ee3 8388e383 aae38383 e382afe3 82b90000
		0015001c 662f2f34 39396b39 35346436 4f4c3334 6f4c3946 53547679 36347341
		0014000b 6578616d 706c652e 6f726700
		00080014 f6702465 6dd64a3e 02b8e071 2e85c9a2 8ca89666");
	(data, hex("e8ca7ad59d5eb0518e312911d2dab2a9"))
}

#[test]
fn rfc5769_request() {
	let data = request();
	let m = StunMessage::parse(&data).unwrap();
	m.verify(PASSWORD).unwrap();
	assert_eq!(m.verify(b"wrong"), Err(Error::Integrity));
	assert_eq!(m.username, Some(&b"evtj:h6vY"[..]));
	let expected = Binding {
		priority: Some(0x6e00_01ff),
		role: Some(Role::Controlled(0x932f_f9b1_5126_3b36)),
		..Binding::new(Class::Request, ID)
	};
	assert_eq!(m.binding, expected);
	assert_eq!(m.unsupported, None);
}

#[test]
fn rfc5769_responses() {
	for (data, mapped) in [
		(response_v4(), "192.0.2.1:32853"),
		(response_v6(), "[2001:db8:1234:5678:11:2233:4455:6677]:32853"),
	] {
		let m = StunMessage::parse(&data).unwrap();
		m.verify(PASSWORD).unwrap();
		assert_eq!(m.binding.class, Class::Success);
		let mapped: SocketAddr = mapped.parse().unwrap();
		assert_eq!(m.binding.mapped, Some(mapped.try_into().unwrap()));
	}
}

#[test]
fn rfc5769_long_term_authentication() {
	let (data, key) = long_term();
	let m = StunMessage::parse(&data).unwrap();
	m.verify(&key).unwrap();
	assert_eq!(m.username, Some("マトリックス".as_bytes()));
	assert_eq!(m.unsupported, None);
}

/// Every single-bit error is caught, by the framing, the fingerprint or the integrity check.
#[test]
fn corruption_never_verifies() {
	for data in [request(), response_v4(), response_v6()] {
		for bit in 0..data.len() * 8 {
			let mut data = data.clone();
			data[bit / 8] ^= 1 << (bit % 8);
			let accepted = StunMessage::parse(&data).is_ok_and(|m| m.verify(PASSWORD).is_ok());
			// Only the type of FINGERPRINT itself is covered by neither: an optional attribute there is ignored.
			let kind = data.len() - 8..data.len() - 6;
			assert!(!accepted || kind.contains(&(bit / 8)), "bit {bit}");
		}
		for len in 0..data.len() {
			assert!(StunMessage::parse(&data[..len]).is_err());
		}
	}
}

/// Append an attribute and fix the header's length.
fn append(data: &mut Vec<u8>, kind: u16, value: &[u8]) {
	data.extend(kind.to_be_bytes());
	data.extend((value.len() as u16).to_be_bytes());
	data.extend(value);
	data.resize(data.len().next_multiple_of(4), 0);
	let len = data.len() as u16 - 20;
	data[2..4].copy_from_slice(&len.to_be_bytes());
}

fn bare(kind: u16) -> Vec<u8> {
	let mut data = kind.to_be_bytes().to_vec();
	data.extend([0, 0, 0x21, 0x12, 0xa4, 0x42]);
	data.extend(ID);
	data
}

#[test]
fn attribute_rules() {
	// Nothing after MESSAGE-INTEGRITY counts, and the first of a repeat does.
	let mut data = bare(1);
	append(&mut data, 0x0024, &[0, 0, 0, 1]);
	append(&mut data, 0x0024, &[0, 0, 0, 2]);
	append(&mut data, 0x0008, &[0; 20]);
	append(&mut data, 0x0025, &[]);
	append(&mut data, 0x7fff, &[]);
	let m = StunMessage::parse(&data).unwrap();
	assert_eq!(m.binding.priority, Some(1));
	assert!(!m.binding.use_candidate);
	assert_eq!(m.unsupported, None);
	assert_eq!(m.verify(PASSWORD), Err(Error::Integrity));

	let mut data = bare(1);
	append(&mut data, 0x8fff, &[1]);
	append(&mut data, 0x7ffe, &[1]);
	append(&mut data, 0x7fff, &[1]);
	let m = StunMessage::parse(&data).unwrap();
	assert_eq!(m.unsupported, Some(0x7ffe));
	assert_eq!(m.verify(PASSWORD), Err(Error::Integrity), "unsigned");

	// Wrong lengths, both roles, and an error code that does not go with the class.
	for bad in [
		vec![(0x0024, vec![0; 3])],
		vec![(0x0025, vec![0; 4])],
		vec![(0x0008, vec![0; 16])],
		vec![(0x0006, vec![])],
		vec![(0x0020, vec![0, 1, 0, 0])],
		vec![(0x0020, vec![0, 3, 0, 0, 0, 0, 0, 0])],
		vec![(0x8029, vec![0; 8]), (0x802a, vec![0; 8])],
		vec![(0x8029, vec![0; 4])],
		vec![(0x0009, vec![0, 0, 4, 0])],
	] {
		let mut data = bare(1);
		for (kind, value) in &bad {
			append(&mut data, *kind, value);
		}
		assert_eq!(StunMessage::parse(&data).unwrap_err(), Error::Stun, "{bad:?}");
	}
	assert_eq!(StunMessage::parse(&bare(0x111)).unwrap_err(), Error::Stun);
	assert_eq!(StunMessage::parse(&bare(0x003)).unwrap_err(), Error::Stun);
	let mut trailing = request();
	append(&mut trailing, 0x8022, b"late");
	assert!(StunMessage::parse(&trailing).is_err());
}

/// CRC-32 a bit at a time.
fn crc(data: &[u8]) -> u32 {
	!data.iter().fold(!0, |crc, &b| {
		(0..8).fold(crc ^ u32::from(b), |crc, _| {
			(crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
		})
	})
}

fn address() -> impl Strategy<Value = Address> {
	let v4 = any::<([u8; 4], u16)>().prop_map(SocketAddr::from);
	let v6 = any::<([u8; 16], u16)>().prop_map(SocketAddr::from);
	prop_oneof![v4, v6].prop_filter_map("unusable", |a| Address::try_from(a).ok())
}

fn binding() -> impl Strategy<Value = Binding> {
	let role = prop_oneof![
		any::<u64>().prop_map(Role::Controlling),
		any::<u64>().prop_map(Role::Controlled)
	];
	(
		0..4usize,
		any::<[u8; 12]>(),
		any::<Option<u32>>(),
		proptest::option::of(role),
		any::<bool>(),
		proptest::option::of(address()),
		300u16..700,
		any::<Option<u16>>(),
	)
		.prop_map(|(class, id, priority, role, use_candidate, mapped, error, unknown)| {
			let class = [Class::Request, Class::Indication, Class::Success, Class::Failure][class];
			Binding {
				priority,
				role,
				use_candidate,
				mapped,
				unknown,
				error: (class == Class::Failure).then_some(error),
				..Binding::new(class, id)
			}
		})
}

proptest! {
	#[test]
	fn round_trip(binding in binding(), username in proptest::collection::vec(any::<u8>(), 0..=512),
			key in proptest::option::of(proptest::collection::vec(any::<u8>(), 0..100))) {
		let mut out = [0; 700];
		let len = write_stun(&mut out, binding, &username, key.as_deref()).unwrap();
		prop_assert_eq!(write_stun(&mut vec![0; len - 1], binding, &username, key.as_deref()), Err(Error::Short));
		let data = &out[..len];
		let expected = crc(&data[..len - 8]) ^ 0x5354_554e;
		prop_assert_eq!(&data[len - 4..], expected.to_be_bytes());
		let m = StunMessage::parse(data).unwrap();
		prop_assert_eq!(m.binding, binding);
		prop_assert_eq!(m.username.unwrap_or_default(), username);
		match key {
			Some(key) => prop_assert!(m.verify(&key).is_ok()),
			None => prop_assert_eq!(m.verify(b""), Err(Error::Integrity)),
		}
	}

	#[test]
	fn addresses_unmap(ip: [u8; 4], port: u16) {
		let plain = SocketAddr::from((ip, port));
		let mapped = SocketAddr::from((std::net::Ipv4Addr::from(ip).to_ipv6_mapped(), port));
		prop_assert_eq!(Address::try_from(plain), Address::try_from(mapped));
		if let Ok(address) = Address::try_from(mapped) {
			prop_assert_eq!(SocketAddr::from(address), plain);
		}
	}
}
