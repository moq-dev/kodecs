//! The ciphers and per-source state around the proven SRTP core.
//!
//! A sender and a receiver each own their key, and a key cannot be copied. So no two senders
//! share a key by accident, which would repeat nonces.
use crate::{Error, Extension, SharedRing, ViewerCursor, api, rtp::push};
use aes::Aes128Enc;
use aes_gcm::{Aes128Gcm, aead::AeadInOut};
pub use api::SrtpProfile;
use api::{Sealed, Window};
use ctr::{
	Ctr128BE,
	cipher::{InnerIvInit, StreamCipher, StreamCipherCoreWrapper},
};
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use std::{fmt, num::NonZeroUsize, panic::RefUnwindSafe};
use zeroize::{Zeroize, Zeroizing};

/// The master key and salt for one direction.
pub struct SrtpKey {
	profile: SrtpProfile,
	key: Zeroizing<[u8; 16]>,
	salt: Zeroizing<[u8; 14]>,
	identifier: Vec<u8>,
}

impl fmt::Debug for SrtpKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SrtpKey")
			.field("profile", &self.profile)
			.finish_non_exhaustive()
	}
}

impl SrtpKey {
	/// The salt is 12 bytes for AES-GCM and 14 for AES-CM. Never use a key for two senders.
	pub fn new(profile: SrtpProfile, key: [u8; 16], salt: &[u8]) -> Result<Self, Error> {
		let len = match profile {
			SrtpProfile::AeadAes128Gcm => 12,
			SrtpProfile::Aes128CmSha1_80 => 14,
		};
		if salt.len() != len {
			return Err(Error::Credentials);
		}
		let mut padded = Zeroizing::new([0; 14]);
		padded[..len].copy_from_slice(salt);
		Ok(Self {
			profile,
			key: Zeroizing::new(key),
			salt: padded,
			identifier: Vec::new(),
		})
	}

	/// Send this master key identifier in each packet, and require it in each received. DTLS-SRTP
	/// has at most 255 bytes (RFC 5764 section 4.1.1), and WebRTC has none.
	pub fn with_identifier(mut self, identifier: &[u8]) -> Result<Self, Error> {
		if identifier.len() > 255 {
			return Err(Error::Limit);
		}
		self.identifier = identifier.to_vec();
		Ok(self)
	}
}

enum Cipher {
	Gcm(Aes128Gcm),
	Cm { cipher: Aes128Enc, mac: Hmac<Sha1> },
}

/// Session keys for SRTP or for SRTCP.
struct Keys {
	cipher: Cipher,
	salt: Zeroizing<[u8; 14]>,
}

fn keystream(cipher: &Aes128Enc, counter: [u8; 16]) -> Ctr128BE<Aes128Enc> {
	StreamCipherCoreWrapper::from_core(ctr::CtrCore::inner_iv_init(cipher.clone(), &counter.into()))
}

impl Keys {
	fn derive(master: &SrtpKey, rtcp: bool) -> Self {
		let schedule = api::schedule(*master.salt, rtcp);
		let prf = Aes128Enc::new(&(*master.key).into());
		let mut key = Zeroizing::new([0; 16]);
		keystream(&prf, schedule.cipher).apply_keystream(&mut *key);
		let mut auth = Zeroizing::new([0; 20]);
		keystream(&prf, schedule.auth).apply_keystream(&mut *auth);
		let mut salt = Zeroizing::new([0; 14]);
		keystream(&prf, schedule.salt).apply_keystream(&mut *salt);
		Self::new(master.profile, *key, *auth, *salt)
	}

	fn new(profile: SrtpProfile, mut key: [u8; 16], mut auth: [u8; 20], salt: [u8; 14]) -> Self {
		let cipher = match profile {
			SrtpProfile::AeadAes128Gcm => Cipher::Gcm(Aes128Gcm::new(&key.into())),
			SrtpProfile::Aes128CmSha1_80 => Cipher::Cm {
				cipher: Aes128Enc::new(&key.into()),
				mac: Hmac::new_from_slice(&auth).expect("HMAC takes a key of any length"),
			},
		};
		key.zeroize();
		auth.zeroize();
		Self {
			cipher,
			salt: Zeroizing::new(salt),
		}
	}

	/// Encrypt and tag a packet whose SRTCP word, if any, is in place.
	fn seal(&self, data: &mut [u8], at: &Sealed, index: u64) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce = api::nonce(*self.salt, at.ssrc, index);
				let word = word(data, at);
				let (clear, rest) = data.split_at_mut(at.start);
				let mut joined = [0; 12];
				let tag = cipher
					.encrypt_inout_detached(
						&nonce.into(),
						associated(clear, word, &mut joined),
						(&mut rest[..at.end - at.start]).into(),
					)
					.map_err(|_| Error::Limit)?;
				data[at.tag..at.tag_end].copy_from_slice(&tag);
			}
			Cipher::Cm { cipher, mac } => {
				let counter = api::counter(*self.salt, at.ssrc, index);
				keystream(cipher, counter).apply_keystream(&mut data[at.start..at.end]);
				let tag = authenticate(mac, data, at, index).finalize().into_bytes();
				data[at.tag..at.tag_end].copy_from_slice(&tag[..at.tag_end - at.tag]);
			}
		}
		Ok(())
	}

	/// Check the tag in constant time, and only then decrypt.
	fn open(&self, data: &mut [u8], at: &Sealed, index: u64) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce = api::nonce(*self.salt, at.ssrc, index);
				let word = word(data, at);
				let mut tag = [0; 16];
				tag.copy_from_slice(&data[at.tag..at.tag_end]);
				let (clear, rest) = data.split_at_mut(at.start);
				let mut joined = [0; 12];
				cipher
					.decrypt_inout_detached(
						&nonce.into(),
						associated(clear, word, &mut joined),
						(&mut rest[..at.end - at.start]).into(),
						&tag.into(),
					)
					.map_err(|_| Error::Authentication)?;
			}
			Cipher::Cm { cipher, mac } => {
				authenticate(mac, data, at, index)
					.verify_truncated_left(&data[at.tag..at.tag_end])
					.map_err(|_| Error::Authentication)?;
				let counter = api::counter(*self.salt, at.ssrc, index);
				keystream(cipher, counter).apply_keystream(&mut data[at.start..at.end]);
			}
		}
		Ok(())
	}
}

/// The E flag and index of SRTCP, which has them, and SRTP not.
fn word(data: &[u8], at: &Sealed) -> Option<[u8; 4]> {
	data[at.word..at.mki].try_into().ok()
}

/// GCM's associated data: the clear header, and for SRTCP the word too (RFC 7714 section 9.2).
fn associated<'a>(clear: &'a [u8], word: Option<[u8; 4]>, joined: &'a mut [u8; 12]) -> &'a [u8] {
	let Some(word) = word else {
		return clear;
	};
	joined[..8].copy_from_slice(clear);
	joined[8..].copy_from_slice(&word);
	joined
}

/// SRTCP covers its index in the packet. SRTP covers the rollover counter, which is not sent.
fn authenticate(mac: &Hmac<Sha1>, data: &[u8], at: &Sealed, index: u64) -> Hmac<Sha1> {
	let mac = mac.clone().chain_update(&data[..at.mki]);
	if at.word == at.mki {
		mac.chain_update(api::rollover(index))
	} else {
		mac
	}
}

/// Seals the packets of one direction, each under its own nonce.
///
/// A source's sequence numbers have to count up, by less than 32768 at a time. One that repeats
/// fails with `Sequence`, so send a lost packet again as RTX, under its own source.
///
/// Sealing never allocates, except for a source's first packet.
pub struct SrtpSender {
	profile: SrtpProfile,
	rtp: Keys,
	rtcp: Keys,
	identifier: Vec<u8>,
	/// The last index of each source.
	sources: Vec<(u32, u64)>,
	/// The next SRTCP index, which all sources share.
	control: u32,
}

impl fmt::Debug for SrtpSender {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SrtpSender")
			.field("profile", &self.profile)
			.finish_non_exhaustive()
	}
}

impl SrtpSender {
	pub fn new(key: SrtpKey) -> Self {
		Self {
			profile: key.profile,
			rtp: Keys::derive(&key, false),
			rtcp: Keys::derive(&key, true),
			identifier: key.identifier,
			sources: Vec::new(),
			control: 0,
		}
	}

	/// Seal the RTP packet in the first `len` bytes of `buffer`, and return its new length. An
	/// error leaves the packet as it was and uses up nothing.
	pub fn protect_rtp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let clear = buffer.get(..len).ok_or(Error::Short)?;
		let at = api::seal_layout(clear, buffer.len(), self.profile, false, self.identifier.len())?;
		let place = self.sources.iter().position(|source| source.0 == at.ssrc);
		let index = api::follow(place.map(|i| self.sources[i].1), api::sequence(clear)?)?;
		if place.is_none() {
			self.sources.try_reserve(1).map_err(|_| Error::Allocation)?;
		}
		buffer[at.mki..at.mki_end].copy_from_slice(&self.identifier);
		self.rtp.seal(buffer, &at, index)?;
		match place {
			Some(i) => self.sources[i].1 = index,
			None => self.sources.push((at.ssrc, index)),
		}
		Ok(at.len)
	}

	/// Seal the compound RTCP packet in the first `len` bytes of `buffer`, and return its new
	/// length. An error leaves the packet as it was and uses up nothing.
	pub fn protect_rtcp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let clear = buffer.get(..len).ok_or(Error::Short)?;
		let at = api::seal_layout(clear, buffer.len(), self.profile, true, self.identifier.len())?;
		let (word, next) = api::write_word(self.control)?;
		buffer[at.word..at.mki].copy_from_slice(&word);
		buffer[at.mki..at.mki_end].copy_from_slice(&self.identifier);
		self.rtcp.seal(buffer, &at, self.control.into())?;
		self.control = next;
		Ok(at.len)
	}

	/// Write a viewer's next packet from the shared history, sealed. The payload is copied once,
	/// into `out`. None at the live edge.
	///
	/// An error consumes nothing. See [`ViewerCursor::send`] for the extensions and for lagging.
	pub fn send(
		&mut self,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<usize>, Error> {
		let Some((start, payload)) = viewer.stage(ring, profile, extensions, out)? else {
			return Ok(None);
		};
		let len = append(out, start, payload)?;
		let len = self.protect_rtp(out, len)?;
		viewer.advance()?;
		Ok(Some(len))
	}

	/// Answer a NACK with an RTX packet, sealed. None when this viewer was not sent `sequence`, or
	/// the history no longer holds it.
	pub fn retransmit(
		&mut self,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
	) -> Result<Option<usize>, Error> {
		let Some((start, payload)) = viewer.stage_retransmit(ring, sequence, profile, extensions, out)? else {
			return Ok(None);
		};
		let start = append(out, start, &api::write_osn(sequence))?;
		let len = append(out, start, payload)?;
		let len = self.protect_rtp(out, len)?;
		viewer.advance_retransmit();
		Ok(Some(len))
	}
}

fn append(out: &mut [u8], at: usize, data: &[u8]) -> Result<usize, Error> {
	let end = at + data.len();
	out.get_mut(at..end).ok_or(Error::Short)?.copy_from_slice(data);
	Ok(end)
}

struct Source {
	ssrc: u32,
	rtp: Window,
	rtcp: Window,
}

/// Opens the packets of one direction, and refuses any that was altered or came before.
///
/// Only an authentic packet adds a source or moves its window. The sources never go away, so
/// their limit bounds the memory.
pub struct SrtpReceiver {
	profile: SrtpProfile,
	rtp: Keys,
	rtcp: Keys,
	identifier: Vec<u8>,
	sources: Vec<Source>,
	limit: NonZeroUsize,
}

// The windows are opaque handles, which only `&mut self` changes, and they never panic.
impl RefUnwindSafe for SrtpReceiver {}

impl fmt::Debug for SrtpReceiver {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SrtpReceiver")
			.field("profile", &self.profile)
			.field("sources", &self.sources.len())
			.finish_non_exhaustive()
	}
}

impl SrtpReceiver {
	/// Accept packets from at most this many sources, counting media, RTX and RTCP senders.
	pub fn new(key: SrtpKey, max_sources: NonZeroUsize) -> Self {
		Self {
			profile: key.profile,
			rtp: Keys::derive(&key, false),
			rtcp: Keys::derive(&key, true),
			identifier: key.identifier,
			sources: Vec::new(),
			limit: max_sources,
		}
	}

	/// Open an RTP packet in place, and return the clear packet. After an error, drop it.
	pub fn unprotect_rtp<'a>(&mut self, data: &'a mut [u8]) -> Result<&'a [u8], Error> {
		self.unprotect(data, false)
	}

	/// Open a compound RTCP packet in place, and return the clear packet. After an error, drop it.
	pub fn unprotect_rtcp<'a>(&mut self, data: &'a mut [u8]) -> Result<&'a [u8], Error> {
		self.unprotect(data, true)
	}

	fn unprotect<'a>(&mut self, data: &'a mut [u8], rtcp: bool) -> Result<&'a [u8], Error> {
		let at = api::open_layout(data, self.profile, rtcp, self.identifier.len())?;
		if data[at.mki..at.mki_end] != self.identifier {
			return Err(Error::Authentication);
		}
		let known = self.sources.iter().position(|source| source.ssrc == at.ssrc);
		if known.is_none() && self.sources.len() >= self.limit.get() {
			return Err(Error::Limit);
		}
		let mut fresh = None;
		let source = match known {
			Some(i) => &mut self.sources[i],
			None => fresh.insert(Source {
				ssrc: at.ssrc,
				rtp: Window::new(),
				rtcp: Window::new(),
			}),
		};
		let (keys, window) = if rtcp {
			(&self.rtcp, &mut source.rtcp)
		} else {
			(&self.rtp, &mut source.rtp)
		};
		let index = if rtcp {
			api::read_word(&data[at.word..at.mki])?.into()
		} else {
			window.estimate(api::sequence(data)?)?
		};
		window.check(index)?;
		keys.open(data, &at, index)?;
		window.accept(index);
		if let Some(source) = fresh {
			push(&mut self.sources, source)?;
		}
		Ok(&data[..at.end])
	}
}

#[cfg(test)]
mod test;
