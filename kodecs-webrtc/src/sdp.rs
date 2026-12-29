//! Names for the two sides of the proven parser and writer.
use crate::{Codec, api};
pub use api::{
	Description, Direction, Encoding, Feedback, HeaderExtension, HostCandidate, Media, MediaKind, SdpError, Setup,
};

impl std::fmt::Display for SdpError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Limit => "SDP exceeds 64 KiB or 128 entries in a list",
			Self::Syntax => "malformed or misplaced SDP line",
			Self::Origin => "malformed SDP origin",
			Self::Media => "unsupported or missing SDP media section",
			Self::Bundle => "SDP media sections are not one bundle",
			Self::Mux => "SDP media section without rtcp-mux",
			Self::Ice => "missing or invalid ICE credentials or options",
			Self::Fingerprint => "missing or invalid SHA-256 fingerprint",
			Self::Setup => "missing or invalid DTLS setup role",
			Self::Candidate => "invalid ICE candidate",
			Self::Mid => "missing or invalid media identification",
			Self::Payload => "invalid or contradictory payload type",
			Self::Extension => "invalid or contradictory header extension",
			Self::Duplicate => "repeated SDP attribute or identifier",
			Self::Answer => "SDP answer does not match its offer",
			Self::Allocation => "allocation failed",
		})
	}
}
impl std::error::Error for SdpError {}

/// Leaves out the ICE password, like [`IceCredentials`](crate::IceCredentials).
impl std::fmt::Debug for Description {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Description")
			.field("id", &self.id)
			.field("version", &self.version)
			.field("ice_lite", &self.ice_lite)
			.field("ice_options", &self.ice_options)
			.field("username_fragment", &self.username_fragment)
			.field("fingerprint", &self.fingerprint)
			.field("setup", &self.setup)
			.field("candidates", &self.candidates)
			.field("end_of_candidates", &self.end_of_candidates)
			.field("media", &self.media)
			.finish_non_exhaustive()
	}
}

impl Encoding {
	/// The codec this crate packetizes, if it is one.
	pub fn codec(&self) -> Option<Codec> {
		let is = |name| self.name.eq_ignore_ascii_case(name);
		match self.clock_rate {
			48000 if is("opus") => Some(Codec::Opus),
			90000 if is("H264") => Some(Codec::H264),
			90000 if is("H265") => Some(Codec::H265),
			90000 if is("VP8") => Some(Codec::Vp8),
			90000 if is("VP9") => Some(Codec::Vp9),
			90000 if is("AV1") => Some(Codec::Av1),
			_ => None,
		}
	}

	/// The payload type that this `rtx` format retransmits (RFC 4588).
	pub fn associated(&self) -> Option<u8> {
		if !self.name.eq_ignore_ascii_case("rtx") {
			return None;
		}
		api::associated(&self.parameters)
	}
}

/// Read a WHIP or WHEP offer. Every media section has to share one bundle with rtcp-mux, and a
/// contradiction fails the whole offer.
///
/// Only UDP host candidates with a literal address are kept, since a browser's mDNS names
/// cannot be dialed. An agent learns such a peer's address from its checks.
pub fn parse_offer(text: &str) -> Result<Description, SdpError> {
	api::parse_sdp(text, false)
}

/// Read an answer. Then hold it to the offer with [`check_answer`].
pub fn parse_answer(text: &str) -> Result<Description, SdpError> {
	api::parse_sdp(text, true)
}

/// Write an offer that [`parse_offer`] reads back equal, by the same rules.
pub fn write_offer(offer: &Description) -> Result<String, SdpError> {
	api::write_sdp(offer.clone(), false)
}

/// Check an answer against its offer and write it.
pub fn write_answer(offer: &Description, answer: &Description) -> Result<String, SdpError> {
	check_answer(offer, answer)?;
	api::write_sdp(answer.clone(), true)
}

/// Whether an answer keeps the offer's sections in order and takes only formats, extensions
/// and directions that it offered.
pub fn check_answer(offer: &Description, answer: &Description) -> Result<(), SdpError> {
	api::check_answer(offer.clone(), answer.clone())
}
