//! The ciphers and per-source state around the proven SRTP core.
//!
//! A sender and a receiver each own their key, and a key cannot be copied. So no two senders
//! share a key by accident, which would repeat nonces.
use crate::{Error, Extension, SharedRing, ViewerCursor, api};
use aes::Aes128Enc;
use aes_gcm::{
	AesGcm,
	aead::{AeadInOut, KeyInit as _, inout::InOutBuf},
	aes::cipher::consts::U12,
};
use api::Sealed;
pub use api::SrtpProfile;
#[cfg(test)]
use api::Window;
use ctr::{
	Ctr128BE, CtrCore,
	cipher::{InnerIvInit, StreamCipher, StreamCipherCore, StreamCipherCoreWrapper},
	flavors,
};
use hmac::{Hmac, digest::CtOutput};
use sha1::Sha1;
use std::{fmt, num::NonZeroUsize};
use zeroize::{Zeroize, Zeroizing};

type Aes128GcmEnc = AesGcm<Aes128Enc, U12>;

/// SHA-1 initial hash state (FIPS 180-4 section 5.3.1).
const SHA1_IV: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];

/// Precomputed HMAC-SHA1 inner/outer pad states (40 bytes total) for 20-byte SRTP auth keys.
/// Avoids cloning `Hmac<Sha1>` (128 bytes + block-buffer zeroize) on every packet.
struct HmacSha1 {
	ipad: Zeroizing<[u32; 5]>,
	opad: Zeroizing<[u32; 5]>,
}

impl HmacSha1 {
	fn new(key: &[u8; 20]) -> Self {
		let mut ipad_block = Zeroizing::new([0x36u8; 64]);
		let mut opad_block = Zeroizing::new([0x5cu8; 64]);
		for i in 0..20 {
			ipad_block[i] ^= key[i];
			opad_block[i] ^= key[i];
		}
		let mut ipad = Zeroizing::new(SHA1_IV);
		let mut opad = Zeroizing::new(SHA1_IV);
		sha1::block_api::compress(&mut ipad, std::slice::from_ref(&*ipad_block));
		sha1::block_api::compress(&mut opad, std::slice::from_ref(&*opad_block));
		Self { ipad, opad }
	}

	/// Compute the 20-byte HMAC-SHA1 tag over `data` followed by an optional 4-byte SRTP rollover
	/// counter (omitted for SRTCP, whose index is already inside `data`).
	#[inline]
	fn tag(&self, data: &[u8], rollover: Option<[u8; 4]>) -> [u8; 20] {
		let mut h = *self.ipad;
		let (blocks, rem) = data.as_chunks::<64>();
		if !blocks.is_empty() {
			sha1::block_api::compress(&mut h, blocks);
		}
		let rollover_len = if rollover.is_some() { 4usize } else { 0 };
		let total_bits = (64u64 + data.len() as u64 + rollover_len as u64).wrapping_mul(8);
		let r = rem.len();
		let m = r + rollover_len;
		if m < 56 {
			let mut block = [0u8; 64];
			block[..r].copy_from_slice(rem);
			if let Some(roc) = rollover {
				block[r..r + 4].copy_from_slice(&roc);
			}
			block[m] = 0x80;
			block[56..64].copy_from_slice(&total_bits.to_be_bytes());
			sha1::block_api::compress(&mut h, std::slice::from_ref(&block));
		} else {
			let mut pair = [[0u8; 64]; 2];
			pair[0][..r].copy_from_slice(rem);
			if let Some(roc) = rollover {
				let first = 64 - r;
				if first >= 4 {
					pair[0][r..r + 4].copy_from_slice(&roc);
				} else {
					pair[0][r..64].copy_from_slice(&roc[..first]);
					pair[1][..4 - first].copy_from_slice(&roc[first..]);
				}
			}
			if m < 64 {
				pair[0][m] = 0x80;
			} else {
				pair[1][m - 64] = 0x80;
			}
			pair[1][56..64].copy_from_slice(&total_bits.to_be_bytes());
			sha1::block_api::compress(&mut h, &pair);
		}
		let mut outer = [0u8; 64];
		for (i, w) in h.iter().enumerate() {
			outer[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
		}
		outer[20] = 0x80;
		// Outer input is the 64-byte opad block + 20-byte inner hash = 672 bits.
		outer[56..64].copy_from_slice(&672u64.to_be_bytes());
		let mut oh = *self.opad;
		sha1::block_api::compress(&mut oh, std::slice::from_ref(&outer));
		let mut out = [0u8; 20];
		for (i, w) in oh.iter().enumerate() {
			out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
		}
		out
	}

	/// Compare the truncated left prefix in constant time via RustCrypto's `CtOutput`.
	fn verify_truncated(&self, data: &[u8], rollover: Option<[u8; 4]>, expected: &[u8]) -> Result<(), Error> {
		if expected.is_empty() || expected.len() > 20 {
			return Err(Error::Authentication);
		}
		let mut got = self.tag(data, rollover);
		let mut want = [0u8; 20];
		want[..expected.len()].copy_from_slice(expected);
		got[expected.len()..].fill(0);
		if CtOutput::<Hmac<Sha1>>::new(got.into()) == CtOutput::new(want.into()) {
			Ok(())
		} else {
			Err(Error::Authentication)
		}
	}
}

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
		let len = api::validate_salt(profile, salt.len())?;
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
		api::validate_mki(identifier.len())?;
		self.identifier = identifier.to_vec();
		Ok(self)
	}
}

enum Cipher {
	Gcm(Aes128GcmEnc),
	Cm { cipher: Aes128Enc, mac: HmacSha1 },
}

/// Session keys for SRTP or for SRTCP.
struct Keys {
	cipher: Cipher,
	salt: Zeroizing<[u8; 14]>,
}

#[inline]
fn ctr_core(cipher: &Aes128Enc, counter: [u8; 16]) -> CtrCore<&Aes128Enc, flavors::Ctr128BE> {
	CtrCore::inner_iv_init(cipher, &counter.into())
}

#[inline]
fn keystream(cipher: &Aes128Enc, counter: [u8; 16]) -> Ctr128BE<&Aes128Enc> {
	StreamCipherCoreWrapper::from_core(ctr_core(cipher, counter))
}

impl Keys {
	fn derive(master: &SrtpKey, rtcp: bool) -> Self {
		let schedule = api::schedule(*master.salt, rtcp);
		let prf = Aes128Enc::new(&(*master.key).into());
		let mut key = Zeroizing::new([0; 16]);
		ctr_core(&prf, schedule.cipher).apply_keystream_partial((&mut key[..]).into());
		let mut auth = Zeroizing::new([0; 20]);
		if master.profile == SrtpProfile::Aes128CmSha1_80 {
			ctr_core(&prf, schedule.auth).apply_keystream_partial((&mut auth[..]).into());
		}
		let mut salt = Zeroizing::new([0; 14]);
		ctr_core(&prf, schedule.salt).apply_keystream_partial((&mut salt[..]).into());
		Self::new(master.profile, *key, *auth, *salt)
	}

	fn new(profile: SrtpProfile, mut key: [u8; 16], mut auth: [u8; 20], salt: [u8; 14]) -> Self {
		let cipher = match profile {
			SrtpProfile::AeadAes128Gcm => Cipher::Gcm(Aes128GcmEnc::new(&key.into())),
			SrtpProfile::Aes128CmSha1_80 => Cipher::Cm {
				cipher: Aes128Enc::new(&key.into()),
				mac: HmacSha1::new(&auth),
			},
		};
		key.zeroize();
		auth.zeroize();
		Self {
			cipher,
			salt: Zeroizing::new(salt),
		}
	}

	/// Encrypt and tag a packet whose SRTCP word, if any, is in place, using precomputed IV and rollover.
	fn seal_with_iv(&self, data: &mut [u8], at: &Sealed, iv: [u8; 16], rollover: [u8; 4]) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce: [u8; 12] = [
					iv[0], iv[1], iv[2], iv[3], iv[4], iv[5], iv[6], iv[7], iv[8], iv[9], iv[10], iv[11],
				];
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
				debug_assert_eq!(at.tag_end - at.tag, 16);
				data[at.tag..at.tag + 16].copy_from_slice(&tag);
			}
			Cipher::Cm { cipher, mac } => {
				ctr_core(cipher, iv).apply_keystream_partial((&mut data[at.start..at.end]).into());
				let roc = (at.word == at.mki).then_some(rollover);
				let tag = mac.tag(&data[..at.mki], roc);
				debug_assert_eq!(at.tag_end - at.tag, 10);
				data[at.tag..at.tag + 10].copy_from_slice(&tag[..10]);
			}
		}
		Ok(())
	}

	/// Encrypt a fanout SRTP payload directly from `SharedRing` into `out` in one pass and write
	/// the authentication tag.
	#[inline]
	fn seal_send_with_iv(
		&self,
		out: &mut [u8],
		payload: &[u8],
		at: &Sealed,
		iv: [u8; 16],
		rollover: [u8; 4],
	) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce: [u8; 12] = [
					iv[0], iv[1], iv[2], iv[3], iv[4], iv[5], iv[6], iv[7], iv[8], iv[9], iv[10], iv[11],
				];
				let (clear, rest) = out.split_at_mut(at.start);
				let dst = &mut rest[..at.end - at.start];
				let inout = InOutBuf::new(payload, dst).map_err(|_| Error::Short)?;
				let tag = cipher
					.encrypt_inout_detached(&nonce.into(), clear, inout)
					.map_err(|_| Error::Limit)?;
				debug_assert_eq!(at.tag_end - at.tag, 16);
				out[at.tag..at.tag + 16].copy_from_slice(&tag);
			}
			Cipher::Cm { cipher, mac } => {
				let inout = InOutBuf::new(payload, &mut out[at.start..at.end]).map_err(|_| Error::Short)?;
				ctr_core(cipher, iv).apply_keystream_partial(inout);
				let tag = mac.tag(&out[..at.mki], Some(rollover));
				debug_assert_eq!(at.tag_end - at.tag, 10);
				out[at.tag..at.tag + 10].copy_from_slice(&tag[..10]);
			}
		}
		Ok(())
	}

	/// Encrypt an RTX retransmit packet (2-byte OSN + shared payload) into `out` and write the
	/// authentication tag.
	#[inline]
	fn seal_retransmit_with_iv(
		&self,
		out: &mut [u8],
		osn: [u8; 2],
		payload: &[u8],
		at: &Sealed,
		iv: [u8; 16],
		rollover: [u8; 4],
	) -> Result<(), Error> {
		self.seal_retransmit_inner(out, osn, payload, at, iv, rollover, |cipher, nonce, clear, dst| {
			cipher
				.encrypt_inout_detached(&nonce.into(), clear, dst.into())
				.map(Into::into)
				.map_err(|_| Error::Limit)
		})
	}

	#[inline]
	#[expect(
		clippy::too_many_arguments,
		reason = "mirrors seal_retransmit_with_iv plus test hook"
	)]
	fn seal_retransmit_inner(
		&self,
		out: &mut [u8],
		osn: [u8; 2],
		payload: &[u8],
		at: &Sealed,
		iv: [u8; 16],
		rollover: [u8; 4],
		gcm_encrypt: impl FnOnce(&Aes128GcmEnc, [u8; 12], &[u8], &mut [u8]) -> Result<[u8; 16], Error>,
	) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce: [u8; 12] = [
					iv[0], iv[1], iv[2], iv[3], iv[4], iv[5], iv[6], iv[7], iv[8], iv[9], iv[10], iv[11],
				];
				let (clear, rest) = out.split_at_mut(at.start);
				let dst = &mut rest[..at.end - at.start];
				// `AesGcm::encrypt_inout_detached` accepts one contiguous `InOutBuf`; RTX
				// prepends a 2-byte OSN before the shared payload.
				dst[..2].copy_from_slice(&osn);
				dst[2..].copy_from_slice(payload);
				let tag = match gcm_encrypt(cipher, nonce, clear, dst) {
					Ok(tag) => tag,
					Err(error) => {
						dst.zeroize();
						return Err(error);
					}
				};
				debug_assert_eq!(at.tag_end - at.tag, 16);
				out[at.tag..at.tag + 16].copy_from_slice(&tag);
			}
			Cipher::Cm { cipher, mac } => {
				let mut stream = keystream(cipher, iv);
				stream.apply_keystream_b2b(&osn, &mut out[at.start..at.start + 2]);
				stream.apply_keystream_b2b(payload, &mut out[at.start + 2..at.end]);
				let tag = mac.tag(&out[..at.mki], Some(rollover));
				debug_assert_eq!(at.tag_end - at.tag, 10);
				out[at.tag..at.tag + 10].copy_from_slice(&tag[..10]);
			}
		}
		Ok(())
	}

	/// Check the tag in constant time, and only then decrypt, using precomputed IV and rollover.
	fn open_with_iv(&self, data: &mut [u8], at: &Sealed, iv: [u8; 16], rollover: [u8; 4]) -> Result<(), Error> {
		match &self.cipher {
			Cipher::Gcm(cipher) => {
				let nonce: [u8; 12] = [
					iv[0], iv[1], iv[2], iv[3], iv[4], iv[5], iv[6], iv[7], iv[8], iv[9], iv[10], iv[11],
				];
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
				let roc = (at.word == at.mki).then_some(rollover);
				mac.verify_truncated(&data[..at.mki], roc, &data[at.tag..at.tag_end])?;
				ctr_core(cipher, iv).apply_keystream_partial((&mut data[at.start..at.end]).into());
			}
		}
		Ok(())
	}

	#[cfg(test)]
	fn seal(&self, data: &mut [u8], at: &Sealed, index: u64) -> Result<(), Error> {
		let iv = match &self.cipher {
			Cipher::Gcm(_) => {
				let n = api::nonce(*self.salt, at.ssrc, index);
				[
					n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7], n[8], n[9], n[10], n[11], 0, 0, 0, 0,
				]
			}
			Cipher::Cm { .. } => api::counter(*self.salt, at.ssrc, index),
		};
		self.seal_with_iv(data, at, iv, api::rollover(index))
	}

	#[cfg(test)]
	fn open(&self, data: &mut [u8], at: &Sealed, index: u64) -> Result<(), Error> {
		let iv = match &self.cipher {
			Cipher::Gcm(_) => {
				let n = api::nonce(*self.salt, at.ssrc, index);
				[
					n[0], n[1], n[2], n[3], n[4], n[5], n[6], n[7], n[8], n[9], n[10], n[11], 0, 0, 0, 0,
				]
			}
			Cipher::Cm { .. } => api::counter(*self.salt, at.ssrc, index),
		};
		self.open_with_iv(data, at, iv, api::rollover(index))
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

/// Write RFC 8285 extension elements at `out[16..]` before `prepare_fanout_*` writes the header
/// and zero-pads to a 32-bit boundary.
#[cold]
#[inline(never)]
fn write_extensions(out: &mut [u8], profile: u16, extensions: &[Extension<'_>]) -> Result<usize, Error> {
	if profile == 0 && out.len() < 12 {
		return Err(Error::Short);
	}
	let mut ext_len = 0;
	for ext in extensions {
		let dst = out.get_mut(16 + ext_len..).unwrap_or(&mut []);
		ext_len += api::write_extension(dst, profile, ext.id, ext.value)?;
	}
	Ok(ext_len)
}

/// Seals the packets of one direction, each under its own nonce.
///
/// A source's sequence numbers have to count up, by less than 32768 at a time. One that repeats
/// fails with `Sequence`, so send a lost packet again as RTX, under its own source.
///
/// Sealing never allocates for the first two sources (media and RTX), and thereafter allocates
/// only on a new source's first packet.
pub struct SrtpSender {
	profile: SrtpProfile,
	rtp: Keys,
	rtcp: Keys,
	identifier: Vec<u8>,
	state: api::SenderState,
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
			state: api::SenderState::new(),
		}
	}

	/// Seal the RTP packet in the first `len` bytes of `buffer`, and return its new length. An
	/// error leaves the packet as it was and uses up nothing.
	pub fn protect_rtp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let plan = self
			.state
			.prepare_rtp(buffer, len, self.profile, *self.rtp.salt, &self.identifier)?;
		if let Err(error) = self.rtp.seal_with_iv(buffer, &plan.sealed, plan.iv, plan.rollover) {
			self.state.rollback_rtp(plan.sealed.ssrc, plan.previous);
			return Err(error);
		}
		Ok(plan.sealed.len)
	}

	/// Seal the compound RTCP packet in the first `len` bytes of `buffer`, and return its new
	/// length. An error leaves the packet as it was and uses up nothing.
	pub fn protect_rtcp(&mut self, buffer: &mut [u8], len: usize) -> Result<usize, Error> {
		let plan = self
			.state
			.prepare_rtcp(buffer, len, self.profile, *self.rtcp.salt, &self.identifier)?;
		if let Err(error) = self.rtcp.seal_with_iv(buffer, &plan.sealed, plan.iv, plan.rollover) {
			if let Some(prev) = plan.previous {
				self.state.rollback_rtcp(prev as u32);
			}
			return Err(error);
		}
		Ok(plan.sealed.len)
	}

	/// Write a viewer's next packet from the shared history, sealed directly from `SharedRing` into
	/// `out` in one pass over the payload. None at the live edge.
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
		self.send_with(ring, viewer, profile, extensions, out, Keys::seal_send_with_iv)
	}

	#[inline]
	fn send_with(
		&mut self,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
		seal: impl FnOnce(&Keys, &mut [u8], &[u8], &Sealed, [u8; 16], [u8; 4]) -> Result<(), Error>,
	) -> Result<Option<usize>, Error> {
		let Some(packet) = viewer.peek_send(ring)? else {
			return Ok(None);
		};
		let ext_len = if extensions.is_empty() {
			0
		} else {
			write_extensions(out, profile, extensions)?
		};
		let saved = viewer.state();
		let plan = self.state.prepare_fanout_send(
			viewer.state_mut(),
			self.profile,
			*self.rtp.salt,
			&self.identifier,
			profile,
			ext_len,
			packet.timestamp,
			packet.marker,
			packet.payload.len(),
			out,
		)?;
		if let Err(error) = seal(&self.rtp, out, &packet.payload, &plan.sealed, plan.iv, plan.rollover) {
			*viewer.state_mut() = saved;
			self.state.rollback_rtp(plan.sealed.ssrc, plan.previous);
			return Err(error);
		}
		Ok(Some(plan.sealed.len))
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
		self.retransmit_with(
			ring,
			viewer,
			sequence,
			profile,
			extensions,
			out,
			Keys::seal_retransmit_with_iv,
		)
	}

	#[inline]
	#[expect(clippy::too_many_arguments, reason = "mirrors retransmit plus test seal hook")]
	fn retransmit_with(
		&mut self,
		ring: &SharedRing,
		viewer: &mut ViewerCursor,
		sequence: u16,
		profile: u16,
		extensions: &[Extension<'_>],
		out: &mut [u8],
		seal: impl FnOnce(&Keys, &mut [u8], [u8; 2], &[u8], &Sealed, [u8; 16], [u8; 4]) -> Result<(), Error>,
	) -> Result<Option<usize>, Error> {
		let Some(packet) = viewer.peek_retransmit(ring, sequence)? else {
			return Ok(None);
		};
		let ext_len = if extensions.is_empty() {
			0
		} else {
			write_extensions(out, profile, extensions)?
		};
		let saved = viewer.state();
		let plan = self.state.prepare_fanout_retransmit(
			viewer.state_mut(),
			self.profile,
			*self.rtp.salt,
			&self.identifier,
			profile,
			ext_len,
			packet.timestamp,
			packet.marker,
			packet.payload.len(),
			out,
		)?;
		let osn = api::write_osn(sequence);
		if let Err(error) = seal(
			&self.rtp,
			out,
			osn,
			&packet.payload,
			&plan.sealed,
			plan.iv,
			plan.rollover,
		) {
			*viewer.state_mut() = saved;
			self.state.rollback_rtp(plan.sealed.ssrc, plan.previous);
			return Err(error);
		}
		Ok(Some(plan.sealed.len))
	}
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
	state: api::ReceiverState,
}

impl fmt::Debug for SrtpReceiver {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("SrtpReceiver")
			.field("profile", &self.profile)
			.field("sources", &self.state.len())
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
			state: api::ReceiverState::new(max_sources.get()),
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
		let keys = if rtcp { &self.rtcp } else { &self.rtp };
		let plan = self
			.state
			.prepare_open(data, self.profile, rtcp, *keys.salt, &self.identifier)?;
		keys.open_with_iv(data, &plan.sealed, plan.iv, plan.rollover)?;
		self.state.commit(plan.sealed.ssrc, rtcp, plan.index)?;
		Ok(&data[..plan.sealed.end])
	}
}

#[cfg(test)]
mod test;
