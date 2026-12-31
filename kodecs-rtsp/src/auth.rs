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
			if sha {
				hex(Sha256::digest(s))
			} else {
				hex(Md5::digest(s))
			}
		};
		let cnonce = self.cnonce.as_str();
		let nonce = &c.nonce;
		// Whoever has this hash needs no password.
		let mut ha1 = Zeroizing::new(hash(&join(&[&self.username, &c.realm, &self.password])));
		if c.sess {
			ha1 = Zeroizing::new(hash(&join(&[&ha1, nonce, cnonce])));
		}
		let ha2 = hash(&format!("{method}:{uri}"));
		let response = if c.auth {
			hash(&join(&[&ha1, nonce, &format!("{nc:08x}"), cnonce, "auth", &ha2]))
		} else {
			hash(&join(&[&ha1, nonce, &ha2]))
		};
		let mut out = format!(
			"Digest username={}, realm={}, nonce={}, uri={}, algorithm={name}, response=\"{response}\"",
			quote(&self.username),
			quote(&c.realm),
			quote(nonce),
			quote(uri)
		);
		if c.auth {
			write!(out, ", qop=auth, nc={nc:08x}").unwrap();
		}
		if c.auth || c.sess {
			write!(out, ", cnonce={}", quote(cnonce)).unwrap();
		}
		if let Some(value) = &c.opaque {
			write!(out, ", opaque={}", quote(value)).unwrap();
		}
		Zeroizing::new(out)
	}
}

/// Put colons between the parts of a secret, in one allocation, as growing would leave copies behind.
fn join(parts: &[&str]) -> Zeroizing<String> {
	Zeroizing::new(parts.join(":"))
}

fn hex<T: AsRef<[u8]>>(v: T) -> String {
	let mut out = String::with_capacity(v.as_ref().len() * 2);
	for b in v.as_ref() {
		write!(out, "{b:02x}").unwrap();
	}
	out
}
fn quote(text: &str) -> String {
	format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
