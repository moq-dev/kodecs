//! Adapt the generated driver to Rust's time, byte and credential types.
use crate::{
	Credentials,
	api::{self, Driver, Signal},
	auth::Secret,
};
use bytes::Bytes;
use std::{fmt, time::Duration};

pub use crate::api::Error;

/// A point in time measured from the caller's fixed monotonic origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant(Duration);

impl Instant {
	/// The caller's origin.
	pub const ZERO: Self = Self(Duration::ZERO);

	/// Construct a timestamp from the time elapsed since the origin.
	pub const fn from_elapsed(elapsed: Duration) -> Self {
		Self(elapsed)
	}

	/// Elapsed time to use when scheduling a deadline on the caller's clock.
	pub const fn as_elapsed(self) -> Duration {
		self.0
	}
}

/// Shows only a URL's scheme and authority, hiding path and query credentials.
struct Redact<'a>(&'a str);

impl fmt::Debug for Redact<'_> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let Some((scheme, rest)) = self.0.split_once("://") else {
			return f.write_str("\"[redacted]\"");
		};
		let authority = rest
			.split_once(['/', '?', '#'])
			.map_or(rest, |(authority, _)| authority);
		let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
		write!(f, "{:?}", format!("{scheme}://{authority}/[redacted]"))
	}
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Status(code) => write!(f, "RTSP server returned {code}"),
			Self::Header => f.write_str("malformed RTSP response"),
			Self::Sequence => f.write_str("unexpected RTSP response sequence"),
			Self::Session => f.write_str("invalid RTSP session identifier or timeout"),
			Self::Transport => f.write_str("expected interleaved RTP/AVP/TCP transport"),
			Self::Channel => f.write_str("invalid interleaved channel or frame"),
			Self::Url => f.write_str("invalid RTSP URL"),
			Self::Sdp => f.write_str("invalid SDP description"),
			Self::Challenge => f.write_str("unusable RTSP credentials or authentication challenge"),
			Self::Limit => f.write_str("RTSP resource limit exceeded"),
			Self::State => f.write_str("invalid RTSP session state"),
			Self::Rtp => f.write_str("invalid RTP packet or source"),
			Self::Rtcp => f.write_str("invalid RTCP packet"),
			Self::Payload => f.write_str("invalid or unsupported RTP payload"),
			Self::OutOfMemory => f.write_str("out of memory"),
		}
	}
}
impl std::error::Error for Error {}

/// The negotiated encoding and out-of-band parameter sets, before any media arrives.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Codec {
	H264 {
		sps: Vec<Bytes>,
		pps: Vec<Bytes>,
	},
	H265 {
		vps: Vec<Bytes>,
		sps: Vec<Bytes>,
		pps: Vec<Bytes>,
	},
	/// AudioSpecificConfig, excluding any container or ADTS header.
	Aac(Bytes),
	Opus {
		stereo: bool,
		fec: bool,
		minptime: Option<u16>,
	},
	/// Not set up: another encoding, missing or malformed required parameters, or
	/// an unusable control URL.
	Unsupported,
}

/// A media section, including formats that the driver skips during SETUP.
/// `Debug` hides the path and query of `control`.
#[derive(Clone, PartialEq, Eq)]
pub struct Stream {
	media: String,
	encoding: String,
	payload_type: u8,
	clock_rate: u32,
	channels: Option<u16>,
	control: String,
	fmtp: String,
	codec: Codec,
	format: Option<api::Format>,
}

impl Stream {
	/// SDP media type, such as audio or video.
	pub fn media(&self) -> &str {
		&self.media
	}

	/// The encoding name, or `unsupported` when the SDP does not name one.
	pub fn encoding(&self) -> &str {
		&self.encoding
	}

	/// The first supported payload type, or the first listed if none are supported.
	pub fn payload_type(&self) -> u8 {
		self.payload_type
	}

	/// RTP ticks per second, or zero when the SDP does not state a rate.
	pub fn clock_rate(&self) -> u32 {
		self.clock_rate
	}

	/// Audio channel count if specified.
	pub fn channels(&self) -> Option<u16> {
		self.channels
	}

	/// Resolved SETUP target. May contain a query. Empty for unsupported streams without one.
	pub fn control(&self) -> &str {
		&self.control
	}

	/// Original format parameters for the selected payload type.
	pub fn fmtp(&self) -> &str {
		&self.fmtp
	}

	/// Negotiated codec and parameter sets.
	pub fn codec(&self) -> &Codec {
		&self.codec
	}

	/// Get a supported track from standalone SDP. For a live session, use
	/// [`Event::Setup`] to know when the server has accepted the track.
	pub fn track(&self) -> Option<Track> {
		let format = self.format?;
		Some(Track {
			stream: self.clone(),
			format,
		})
	}
}

/// A supported SDP stream with its validated depacketization parameters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
	stream: Stream,
	pub(crate) format: api::Format,
}

impl Track {
	/// The negotiated stream, including its codec and clock rate.
	pub fn stream(&self) -> &Stream {
		&self.stream
	}
}

impl fmt::Debug for Stream {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Stream")
			.field("media", &self.media)
			.field("encoding", &self.encoding)
			.field("payload_type", &self.payload_type)
			.field("clock_rate", &self.clock_rate)
			.field("channels", &self.channels)
			.field("control", &Redact(&self.control))
			.field("fmtp", &self.fmtp)
			.field("codec", &self.codec)
			.finish()
	}
}

/// The aggregate target and streams in SDP order. `Debug` hides URL paths and queries.
#[derive(Clone, PartialEq, Eq)]
pub struct Description {
	pub control: String,
	pub streams: Vec<Stream>,
}

impl fmt::Debug for Description {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Description")
			.field("control", &Redact(&self.control))
			.field("streams", &self.streams)
			.finish()
	}
}

impl Description {
	/// Parse a complete SDP body relative to Content-Base, Content-Location, or
	/// the DESCRIBE URL. A stream that cannot be set up becomes
	/// [`Codec::Unsupported`]. Only a malformed session is an error.
	pub fn parse(base: &str, body: &[u8]) -> Result<Self, Error> {
		let text = std::str::from_utf8(body).map_err(|_| Error::Sdp)?;
		from_api(api::describe(base, text)?)
	}
}

// Bytes::from(Vec) allocates a shared header when the Vec has spare capacity.
// An exact boxed slice transfers the allocation directly without promotion.
pub(crate) fn owned(data: Vec<u8>) -> Result<Bytes, Error> {
	if data.len() == data.capacity() {
		Ok(Bytes::from(data.into_boxed_slice()))
	} else {
		copy_bytes(&data)
	}
}

pub(crate) fn copy_bytes(data: &[u8]) -> Result<Bytes, Error> {
	let mut out = Vec::new();
	out.try_reserve_exact(data.len()).map_err(|_| Error::OutOfMemory)?;
	if out.capacity() != data.len() {
		return Err(Error::OutOfMemory);
	}
	out.extend_from_slice(data);
	Ok(Bytes::from(out.into_boxed_slice()))
}

fn buffers(sets: Vec<Vec<u8>>) -> Result<Vec<Bytes>, Error> {
	let mut out = Vec::new();
	out.try_reserve_exact(sets.len()).map_err(|_| Error::OutOfMemory)?;
	for set in sets {
		out.push(owned(set)?);
	}
	Ok(out)
}

// A DESCRIBE event and the later SETUP event must independently own a
// description. Bytes::clone can promote a boxed slice with an allocation.
fn pending(stream: &Stream) -> Result<Option<Track>, Error> {
	fn text(s: &str) -> Result<String, Error> {
		let mut out = String::new();
		out.try_reserve_exact(s.len()).map_err(|_| Error::OutOfMemory)?;
		out.push_str(s);
		Ok(out)
	}
	fn sets(input: &[Bytes]) -> Result<Vec<Bytes>, Error> {
		let mut out = Vec::new();
		out.try_reserve_exact(input.len()).map_err(|_| Error::OutOfMemory)?;
		for nal in input {
			out.push(copy_bytes(nal)?);
		}
		Ok(out)
	}
	let Some(format) = stream.format else { return Ok(None) };
	let codec = match &stream.codec {
		Codec::H264 { sps, pps } => Codec::H264 {
			sps: sets(sps)?,
			pps: sets(pps)?,
		},
		Codec::H265 { vps, sps, pps } => Codec::H265 {
			vps: sets(vps)?,
			sps: sets(sps)?,
			pps: sets(pps)?,
		},
		Codec::Aac(config) => Codec::Aac(copy_bytes(config)?),
		Codec::Opus { stereo, fec, minptime } => Codec::Opus {
			stereo: *stereo,
			fec: *fec,
			minptime: *minptime,
		},
		Codec::Unsupported => return Err(Error::State),
	};
	Ok(Some(Track {
		stream: Stream {
			media: text(&stream.media)?,
			encoding: text(&stream.encoding)?,
			control: text(&stream.control)?,
			fmtp: text(&stream.fmtp)?,
			codec,
			..*stream
		},
		format,
	}))
}

fn from_api(mut desc: api::Description) -> Result<Description, Error> {
	let (control, count) = desc.begin();
	let mut streams = Vec::new();
	streams.try_reserve_exact(count).map_err(|_| Error::OutOfMemory)?;
	while let Some(m) = desc.pop() {
		let (codec, format) = match m.codec {
			api::Codec::H264 { sps, pps } => (
				Codec::H264 {
					sps: buffers(sps)?,
					pps: buffers(pps)?,
				},
				Some(api::Format::Avc),
			),
			api::Codec::H265 { vps, sps, pps } => (
				Codec::H265 {
					vps: buffers(vps)?,
					sps: buffers(sps)?,
					pps: buffers(pps)?,
				},
				Some(api::Format::Hevc),
			),
			api::Codec::Aac { config, format } => (Codec::Aac(owned(config)?), Some(format)),
			api::Codec::Opus { stereo, fec, minptime } => {
				(Codec::Opus { stereo, fec, minptime }, Some(api::Format::Opus))
			}
			api::Codec::Unsupported => (Codec::Unsupported, None),
		};
		streams.push(Stream {
			media: m.media,
			encoding: m.encoding,
			payload_type: m.payload_type,
			clock_rate: m.clock_rate,
			channels: m.channels,
			control: m.control,
			fmtp: m.fmtp,
			codec,
			format,
		});
	}
	streams.reverse();
	Ok(Description { control, streams })
}

/// One RTP-Info entry from the PLAY reply. `Debug` hides the URL path and query.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
	pub url: String,
	/// Sequence number of the first packet.
	pub sequence: Option<u16>,
	/// RTP timestamp at the start of the range.
	pub timestamp: Option<u32>,
}

impl fmt::Debug for Origin {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Origin")
			.field("url", &Redact(&self.url))
			.field("sequence", &self.sequence)
			.field("timestamp", &self.timestamp)
			.finish()
	}
}

/// One event. Stream numbers index the original description, including skipped entries.
/// Empty frames and frames on channels that were never set up are dropped.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
	Described(Description),
	/// The server accepted this track. Create its [`crate::Depacketizer`] here.
	Setup {
		stream: usize,
		track: Track,
	},
	/// Empty when PLAY omitted RTP-Info.
	Playing(Vec<Origin>),
	/// A complete interleaved RTP packet.
	Rtp {
		stream: usize,
		payload: Bytes,
	},
	/// A complete interleaved RTCP packet, possibly compound.
	Rtcp {
		stream: usize,
		payload: Bytes,
	},
	Closed,
}

/// One RTSP connection. Drop the session on any protocol error.
/// Use the same monotonic origin for every call. A clock that steps back
/// stands still until it catches up.
pub struct Session {
	core: Driver,
	credentials: Option<Credentials>,
	failed: bool,
	last: Instant,
	pending: Vec<Option<Track>>,
}

impl Session {
	/// Start with a userinfo-free RTSP URL. The driver never dials or follows redirects.
	pub fn new(url: &str, credentials: Option<Credentials>) -> Result<Self, Error> {
		Ok(Self {
			core: Driver::new(url, credentials.is_some())?,
			credentials,
			failed: false,
			last: Instant::ZERO,
			pending: Vec::new(),
		})
	}

	/// Take the next request, including a due keepalive. Write it to the original
	/// connection before reading its reply. The bytes can contain credentials.
	///
	/// The keepalive is `OPTIONS`. An error reply to it (such as 403, 454, or 500)
	/// is ignored, because cameras refuse the method while still counting it as
	/// activity. A redirect is still an error. A session the server did drop shows up as frames stopping or EOF,
	/// so callers need their own media timeout. A 401 is still answered or fatal.
	pub fn transmit(&mut self, now: Instant) -> Result<Option<Bytes>, Error> {
		if self.failed {
			return Err(Error::State);
		}
		let (time, now) = self.time(now)?;
		let login = self.credentials.as_ref().map(Credentials::login);
		let Some((size, workspace)) = self.core.request(now, login, &mut [], &mut [])? else {
			self.last = time;
			return Ok(None);
		};
		let mut request = Secret::buffer(size)?;
		let mut scratch = Secret::buffer(workspace)?;
		self.core
			.request(now, login, &mut request.0, &mut scratch.0)?
			.ok_or(Error::State)?;
		self.last = time;
		// This is the one copy handed to the caller as plain Bytes.
		Ok(Some(Bytes::from(std::mem::take(&mut request.0).into_boxed_slice())))
	}

	/// Consume through one message or the end of this slice. Process any
	/// remaining bytes even when an authentication or keepalive reply returned None.
	pub fn receive(&mut self, now: Instant, input: &mut &[u8]) -> Result<Option<Event>, Error> {
		if self.failed {
			return Err(Error::State);
		}
		self.failed = true;
		let (time, now) = self.time(now)?;
		let (used, signal) = self.core.receive(now, input)?;
		let event = match signal {
			Signal::More => None,
			Signal::Described(desc) => {
				let description = from_api(desc)?;
				let mut tracks = Vec::new();
				tracks
					.try_reserve_exact(description.streams.len())
					.map_err(|_| Error::OutOfMemory)?;
				for stream in &description.streams {
					tracks.push(pending(stream)?);
				}
				self.pending = tracks;
				Some(Event::Described(description))
			}
			Signal::Setup { stream } => {
				let track = self
					.pending
					.get_mut(stream)
					.and_then(Option::take)
					.ok_or(Error::State)?;
				Some(Event::Setup { stream, track })
			}
			Signal::Playing(info) => {
				let mut origins = Vec::new();
				origins.try_reserve_exact(info.len()).map_err(|_| Error::OutOfMemory)?;
				origins.extend(info.into_iter().map(|o| Origin {
					url: o.url,
					sequence: o.sequence,
					timestamp: o.timestamp,
				}));
				Some(Event::Playing(origins))
			}
			Signal::Frame { stream, rtcp, payload } => {
				let payload = owned(payload)?;
				Some(if rtcp {
					Event::Rtcp { stream, payload }
				} else {
					Event::Rtp { stream, payload }
				})
			}
			Signal::Closed => Some(Event::Closed),
		};
		self.last = time;
		*input = &input[used..];
		self.failed = false;
		Ok(event)
	}

	/// Wake at this time to call transmit, measured from the caller's monotonic origin.
	pub fn deadline(&self) -> Option<Instant> {
		if self.failed {
			return None;
		}
		self.core
			.deadline()
			.map(|millis| self.last.max(Instant(Duration::from_millis(millis))))
	}

	/// Request TEARDOWN after the current exchange. Requires a negotiated Session ID.
	pub fn teardown(&mut self) -> Result<(), Error> {
		if self.failed {
			return Err(Error::State);
		}
		self.core.teardown()
	}

	/// At EOF, reject an incomplete message or unanswered request.
	pub fn finish(self) -> Result<(), Error> {
		if self.failed {
			return Err(Error::State);
		}
		if self.core.incomplete() {
			return Err(Error::Header);
		}
		Ok(())
	}

	fn time(&self, now: Instant) -> Result<(Instant, u64), Error> {
		let now = self.last.max(now);
		let millis = now.0.as_millis().try_into().map_err(|_| Error::Limit)?;
		Ok((now, millis))
	}
}
