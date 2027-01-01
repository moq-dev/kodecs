//! Hashes and header serialization for the challenge selected by Rattle.
use crate::api::{Algorithm, Challenge, Error};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use sha2::Sha256;
use std::fmt::{self, Write};
use zeroize::Zeroizing;

/// Username, password and fresh caller-generated client nonce for one connection.
#[derive(Clone)]
pub struct Credentials {
	username: String,
	password: Zeroizing<String>,
	cnonce: Zeroizing<String>,
}

impl fmt::Debug for Credentials {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("Credentials([redacted])")
	}
}

impl Credentials {
	/// Supply an unpredictable, nonempty client nonce. The username may not contain a colon.
	pub fn new(username: &str, password: &str, cnonce: &str) -> Result<Self, Error> {
		if username.contains(':')
			|| cnonce.is_empty()
			|| [username, password, cnonce]
				.iter()
				.any(|s| s.chars().any(char::is_control))
		{
			return Err(Error::Challenge);
		}
		Ok(Self {
			username: username.into(),
			password: Zeroizing::new(password.into()),
			cnonce: Zeroizing::new(cnonce.into()),
		})
	}

	pub(crate) fn authorization(&self, c: &Challenge, method: &str, uri: &str, nc: u32) -> Zeroizing<String> {
		let (name, sha) = match (c.algorithm, c.sess) {
			(Algorithm::Basic, _) => {
				let pair = join(&[&self.username, &self.password]);
				let encoded = Zeroizing::new(STANDARD.encode(pair.as_bytes()));
				return Zeroizing::new(["Basic ", &encoded].concat());
			}
			(Algorithm::Md5, false) => ("MD5", false),
			(Algorithm::Md5, true) => ("MD5-sess", false),
			(Algorithm::Sha256, false) => ("SHA-256", true),
			(Algorithm::Sha256, true) => ("SHA-256-sess", true),
		};
		let hash = |s: &str| {
			// Wipe our digest buffers, including the password-equivalent HA1.
			// This cannot wipe temporaries inside the hash implementations.
			if sha {
				let mut bytes = Zeroizing::new([0; 32]);
				Sha256::new().chain_update(s).finalize_into((&mut *bytes).into());
				hex(&*bytes)
			} else {
				let mut bytes = Zeroizing::new([0; 16]);
				Md5::new().chain_update(s).finalize_into((&mut *bytes).into());
				hex(&*bytes)
			}
		};
		let cnonce = self.cnonce.as_str();
		let nonce = &c.nonce;
		let mut ha1 = hash(&join(&[&self.username, &c.realm, &self.password]));
		if c.sess {
			ha1 = hash(&join(&[&ha1, nonce, cnonce]));
		}
		let ha2 = hash(&join(&[method, uri]));
		let response = if c.auth {
			hash(&join(&[&ha1, nonce, &format!("{nc:08x}"), cnonce, "auth", &ha2]))
		} else {
			hash(&join(&[&ha1, nonce, &ha2]))
		};
		// Count and write with the same formatter, including escapes and optional fields.
		// Growing the string after writing a secret would leave a copy in freed memory.
		let render = |out: &mut dyn Write| -> fmt::Result {
			write!(
				out,
				"Digest username={}, realm={}, nonce={}, uri={}, algorithm={name}, response=\"{}\"",
				Quoted(&self.username),
				Quoted(&c.realm),
				Quoted(nonce),
				Quoted(uri),
				*response
			)?;
			if c.auth {
				write!(out, ", qop=auth, nc={nc:08x}")?;
			}
			if c.auth || c.sess {
				write!(out, ", cnonce={}", Quoted(cnonce))?;
			}
			if let Some(value) = &c.opaque {
				write!(out, ", opaque={}", Quoted(value))?;
			}
			Ok(())
		};
		let mut len = Length(0);
		render(&mut len).unwrap();
		let mut out = Zeroizing::new(String::with_capacity(len.0));
		let capacity = out.capacity();
		render(&mut *out).unwrap();
		debug_assert_eq!(out.capacity(), capacity);
		out
	}
}

/// Put colons between the parts of a secret in one allocation.
fn join(parts: &[&str]) -> Zeroizing<String> {
	Zeroizing::new(parts.join(":"))
}

fn hex(bytes: &[u8]) -> Zeroizing<String> {
	let mut out = Zeroizing::new(String::with_capacity(bytes.len() * 2));
	for b in bytes {
		write!(out, "{b:02x}").unwrap();
	}
	out
}

struct Length(usize);

impl Write for Length {
	fn write_str(&mut self, text: &str) -> fmt::Result {
		self.0 += text.len();
		Ok(())
	}
}

/// Escape directly into the header without temporary copies of the client nonce.
struct Quoted<'a>(&'a str);

impl fmt::Display for Quoted<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_char('"')?;
		for ch in self.0.chars() {
			if matches!(ch, '\\' | '"') {
				f.write_char('\\')?;
			}
			f.write_char(ch)?;
		}
		f.write_char('"')
	}
}
