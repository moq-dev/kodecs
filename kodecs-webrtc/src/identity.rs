//! The certificate that a session presents. WebRTC trusts its fingerprint in the signaling, not
//! who issued it.
use p256::{
	ecdsa::{DerSignature, SigningKey},
	elliptic_curve::Generate,
	pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey},
};
use sha2::{Digest, Sha256};
use std::{fmt, str::FromStr};
use x509_cert::{
	Certificate, TbsCertificate,
	builder::{Builder, CertificateBuilder, profile::BuilderProfile},
	der::{DateTime, Decode, Encode, asn1::UtcTime},
	ext::Extension,
	name::Name,
	serial_number::SerialNumber,
	spki::{SubjectPublicKeyInfoOwned, SubjectPublicKeyInfoRef},
	time::Validity,
};
use zeroize::Zeroizing;

/// A certificate and key that cannot be used, or that the system could not generate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityError;

impl fmt::Display for IdentityError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("not a P-256 certificate with its PKCS#8 key, or no randomness to make one")
	}
}
impl std::error::Error for IdentityError {}

/// A P-256 certificate and its private key. Sessions may share one.
#[derive(Clone)]
pub struct DtlsIdentity {
	certificate: Vec<u8>,
	private_key: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for DtlsIdentity {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("DtlsIdentity")
			.field("fingerprint", &self.fingerprint())
			.finish_non_exhaustive()
	}
}

/// Issued by and to the same name, with no extensions.
struct SelfSigned(Name);

impl BuilderProfile for SelfSigned {
	fn get_issuer(&self, _: &Name) -> Name {
		self.0.clone()
	}
	fn get_subject(&self) -> Name {
		self.0.clone()
	}
	fn build_extensions(
		&self,
		_: SubjectPublicKeyInfoRef<'_>,
		_: SubjectPublicKeyInfoRef<'_>,
		_: &TbsCertificate,
	) -> x509_cert::builder::Result<Vec<Extension>> {
		Ok(Vec::new())
	}
}

fn sign(key: &SigningKey) -> x509_cert::builder::Result<Vec<u8>> {
	let public = SubjectPublicKeyInfoOwned::from_key(key.verifying_key())?;
	// Every date there is, since peers check the fingerprint only. This needs no wall clock, and
	// tells nobody when the key was made.
	let validity = Validity::new(
		UtcTime::from_date_time(DateTime::new(1970, 1, 1, 0, 0, 0)?)?.into(),
		UtcTime::from_date_time(DateTime::new(2049, 12, 31, 23, 59, 59)?)?.into(),
	);
	let digest = Sha256::digest(public.to_der()?);
	let serial = SerialNumber::new(&[&[1], &digest[..8]].concat())?;
	let name = Name::from_str("CN=WebRTC")?;
	CertificateBuilder::new(SelfSigned(name), serial, validity, public)?
		.build::<_, DerSignature>(key)?
		.to_der()
		.map_err(Into::into)
}

impl DtlsIdentity {
	/// Make a key from the system's randomness, and sign a certificate for it.
	pub fn generate() -> Result<Self, IdentityError> {
		let key = SigningKey::try_generate().map_err(|_| IdentityError)?;
		Ok(Self {
			certificate: sign(&key).map_err(|_| IdentityError)?,
			private_key: key.to_pkcs8_der().map_err(|_| IdentityError)?.to_bytes(),
		})
	}

	/// Use a DER certificate for a P-256 key, and that key as PKCS#8 DER.
	pub fn from_der(certificate: &[u8], private_key: &[u8]) -> Result<Self, IdentityError> {
		let key = SigningKey::from_pkcs8_der(private_key).map_err(|_| IdentityError)?;
		let parsed = Certificate::from_der(certificate).map_err(|_| IdentityError)?;
		let expected = key.verifying_key().to_public_key_der().map_err(|_| IdentityError)?;
		let named = parsed.tbs_certificate().subject_public_key_info().to_der();
		if named.map_err(|_| IdentityError)? != expected.as_bytes() {
			return Err(IdentityError);
		}
		Ok(Self {
			certificate: certificate.to_vec(),
			private_key: Zeroizing::new(private_key.to_vec()),
		})
	}

	/// The SHA-256 to signal as [`Description::fingerprint`](crate::Description::fingerprint).
	pub fn fingerprint(&self) -> [u8; 32] {
		fingerprint(&self.certificate)
	}

	pub fn certificate(&self) -> &[u8] {
		&self.certificate
	}

	/// The key as PKCS#8 DER, to store and pass to [`from_der`](Self::from_der).
	pub fn private_key(&self) -> &[u8] {
		&self.private_key
	}
}

pub(crate) fn fingerprint(certificate: &[u8]) -> [u8; 32] {
	Sha256::digest(certificate).into()
}
