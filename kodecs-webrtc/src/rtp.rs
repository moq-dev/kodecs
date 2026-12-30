//! The core returns offsets into the input. Keep payloads and extension values borrowed.
use crate::api;
pub use api::{Error, Header};

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Short => "truncated packet or short output buffer",
			Self::Rtp => "invalid RTP header or padding",
			Self::Extension => "invalid or unsupported RTP extension",
			Self::Rtcp => "invalid or unsupported RTCP packet",
			Self::Payload => "invalid or unsupported codec payload",
			Self::Sequence => "discontinuous or expired packet",
			Self::Limit => "packet or frame exceeds its budget",
			Self::Exhausted => "stream index exhausted",
			Self::Allocation => "allocation failed",
			Self::Stun => "invalid or unexpected STUN message",
			Self::Fingerprint => "STUN fingerprint mismatch",
			Self::Integrity => "STUN message integrity missing or wrong",
			Self::Credentials => "invalid or unknown ICE credentials",
			Self::Candidate => "unusable or unknown transport address",
			Self::Transaction => "answer to no outstanding check",
			Self::Session => "ICE session ended or unknown",
			Self::Protocol => "datagram of an unknown protocol",
			Self::Authentication => "SRTP authentication failed",
			Self::Replay => "SRTP packet replayed or too old",
			Self::NotReady => "no path or keys yet, or output left to poll",
		})
	}
}
impl std::error::Error for Error {}

pub(crate) fn push<T>(out: &mut Vec<T>, value: T) -> Result<(), Error> {
	out.try_reserve(1).map_err(|_| Error::Allocation)?;
	out.push(value);
	Ok(())
}

/// Negotiated RFC 8285 ID and raw bytes. IDs for MID, RID and timestamps come from SDP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extension<'a> {
	pub id: u8,
	pub value: &'a [u8],
}

impl<'a> Extension<'a> {
	/// Read an ASCII media identifier (MID) or restriction identifier (RID).
	pub fn identifier(self) -> Result<&'a str, Error> {
		if self.value.is_empty() || !self.value.iter().all(u8::is_ascii_graphic) {
			return Err(Error::Extension);
		}
		std::str::from_utf8(self.value).map_err(|_| Error::Extension)
	}
	/// Absolute send time in Q6.18 seconds.
	pub fn abs_send_time(self) -> Result<u32, Error> {
		api::abs_send_time(self.value)
	}

	pub fn transport_cc(self) -> Result<u16, Error> {
		if self.value.len() != 2 {
			return Err(Error::Extension);
		}
		api::rtx_sequence(self.value)
	}
}
pub use api::write_abs_send_time;
pub use api::write_osn as write_transport_cc;

/// RFC 3550 packet. Zero profile means no extension block, 0xBEDE uses
/// one-byte elements, and 0x1000..=0x100F uses two-byte elements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket<'a> {
	pub header: Header,
	pub csrc: Vec<u32>,
	pub profile: u16,
	pub extensions: Vec<Extension<'a>>,
	pub payload: &'a [u8],
	pub padding: u8,
}

impl<'a> RtpPacket<'a> {
	pub fn new(header: Header, payload: &'a [u8]) -> Self {
		Self {
			header,
			csrc: Vec::new(),
			profile: 0,
			extensions: Vec::new(),
			payload,
			padding: 0,
		}
	}

	pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
		let h = api::parse_header(data)?;
		let mut p = Self::new(h.header, &data[h.start..h.end]);
		p.padding = h.padding;
		p.profile = h.profile;
		for chunk in data[12..h.csrc_end].as_chunks::<4>().0 {
			push(&mut p.csrc, api::csrc(chunk)?)?;
		}
		if h.profile != 0 {
			let mut rest = &data[h.csrc_end + 4..h.start];
			while !rest.is_empty() {
				let (id, start, end) = api::extension(rest, h.profile)?;
				if id != 0 {
					push(
						&mut p.extensions,
						Extension {
							id,
							value: &rest[start..end],
						},
					)?;
				}
				rest = &rest[end..];
			}
		}
		Ok(p)
	}

	/// Serialize into caller storage. Discard the scratch contents on error.
	pub fn write(&self, out: &mut [u8]) -> Result<usize, Error> {
		let start = write_prefix(
			out,
			self.header,
			&self.csrc,
			self.profile,
			&self.extensions,
			self.padding,
		)?;
		api::finish_rtp(out, start, self.payload, self.padding)
	}
}

/// Write the header and extension elements, before the padding `finish_rtp` adds.
pub(crate) fn write_prefix(
	out: &mut [u8],
	header: Header,
	csrc: &[u32],
	profile: u16,
	extensions: &[Extension<'_>],
	padding: u8,
) -> Result<usize, Error> {
	let mut start = api::write_header(out, header, csrc, profile, 0, padding)?;
	if !extensions.is_empty() {
		let base = start;
		for ext in extensions {
			start += api::write_extension(&mut out[start..], profile, ext.id, ext.value)?;
		}
		api::write_header(out, header, csrc, profile, start - base, padding)?;
	}
	Ok(start)
}

/// Return the RFC 4588 OSN prefix separately so the original payload stays shared.
pub use api::write_osn as rtx_prefix;

pub fn rtx_decapsulate(payload: &[u8]) -> Result<(u16, &[u8]), Error> {
	Ok((api::rtx_sequence(payload)?, &payload[2..]))
}
