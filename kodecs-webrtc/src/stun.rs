//! The core frames messages. The HMAC that authenticates them is computed here.
use crate::{Error, api};
pub use api::{Address, Binding, Class, Role};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use std::net::{IpAddr, SocketAddr};

impl TryFrom<SocketAddr> for Address {
	type Error = Error;

	/// Unmaps IPv4 in IPv6. Refuses what no datagram comes from, and link-local IPv6, whose
	/// scope has no place in SDP or STUN.
	fn try_from(address: SocketAddr) -> Result<Self, Error> {
		let address = match address.ip().to_canonical() {
			IpAddr::V4(ip) => Self::V4(ip.octets(), address.port()),
			IpAddr::V6(ip) => Self::V6(ip.octets(), address.port()),
		};
		if api::usable(address) {
			Ok(address)
		} else {
			Err(Error::Candidate)
		}
	}
}

impl From<Address> for SocketAddr {
	fn from(address: Address) -> Self {
		match address {
			Address::V4(ip, port) => (ip, port).into(),
			Address::V6(ip, port) => (ip, port).into(),
		}
	}
}

impl Binding {
	pub fn new(class: Class, transaction: [u8; 12]) -> Self {
		Self {
			class,
			transaction,
			priority: None,
			role: None,
			use_candidate: false,
			mapped: None,
			error: None,
			unknown: None,
		}
	}
}

fn hmac(key: &[u8]) -> Hmac<Sha1> {
	Hmac::new_from_slice(key).expect("HMAC takes a key of any length")
}

pub(crate) fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
	hmac(key).chain_update(data).finalize().into_bytes().into()
}

/// A STUN Binding message (RFC 5389) that borrows its datagram.
///
/// Parsing checks the FINGERPRINT, which finds corruption and other protocols. Only
/// [`verify`](Self::verify) tells who sent it.
#[derive(Debug, Clone, Copy)]
pub struct StunMessage<'a> {
	pub binding: Binding,
	pub username: Option<&'a [u8]>,
	/// An attribute that must be understood and is not. RFC 5389 section 7.3 answers a request
	/// that has one with error 420, and drops a response.
	pub unsupported: Option<u16>,
	data: &'a [u8],
	integrity: Option<usize>,
}

impl<'a> StunMessage<'a> {
	pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
		let layout = api::parse_stun(data)?;
		Ok(Self {
			binding: layout.binding,
			username: layout.username.map(|(start, len)| &data[start..start + len]),
			unsupported: layout.unsupported,
			data,
			integrity: layout.integrity,
		})
	}

	/// Check MESSAGE-INTEGRITY in constant time. A message without one fails.
	pub fn verify(&self, key: &[u8]) -> Result<(), Error> {
		let start = self.integrity.ok_or(Error::Integrity)?;
		// The length covers the message up to and including this attribute (RFC 5389 section 15.4).
		let mut header = [0; 20];
		header.copy_from_slice(&self.data[..20]);
		api::stun_length(&mut header, start + 24)?;
		hmac(key)
			.chain_update(header)
			.chain_update(&self.data[20..start])
			.verify_slice(&self.data[start + 4..start + 24])
			.map_err(|_| Error::Integrity)
	}
}

/// Write a message, signed when there is a `key`, with its FINGERPRINT. An empty `username` is
/// left out. Discard the contents of `out` on error.
pub fn write_stun(out: &mut [u8], binding: Binding, username: &[u8], key: Option<&[u8]>) -> Result<usize, Error> {
	let mut end = api::write_stun(out, binding, username)?;
	if let Some(key) = key {
		api::stun_length(out, end + 24)?;
		let mac = hmac_sha1(key, &out[..end]);
		end = api::write_integrity(out, end, mac)?;
	}
	api::write_fingerprint(out, end)
}
