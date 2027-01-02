use crate::api::{
	self, Layout, Record, header, tag, write_audio, write_header, write_script, write_tag, write_track, write_video,
};

/// Why FLV bytes or fields were refused.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Error {
	/// The input ends before the field, record or file header does.
	Short,
	/// The file signature, version, flags or data offset is invalid.
	Header,
	/// The tag type is unknown or its stream ID is not zero.
	Tag,
	/// A PreviousTagSize differs from the record before it.
	PreviousSize,
	/// A size does not fit its 24-bit field.
	TooLarge,
	/// The media packet is invalid or unsupported.
	Packet,
	/// The composition time is out of range or not allowed in this packet.
	CompositionTime,
	/// The AMF0 script data is invalid or nested too deeply.
	Script,
	/// The legacy codec is not AAC, MP3 or AVC.
	UnsupportedCodec,
}

impl Error {
	fn from_core(error: api::Error) -> Self {
		match error {
			api::Error::Short => Self::Short,
			api::Error::Header => Self::Header,
			api::Error::Tag => Self::Tag,
			api::Error::PreviousSize => Self::PreviousSize,
			api::Error::TooLarge => Self::TooLarge,
			api::Error::Packet => Self::Packet,
			api::Error::CompositionTime => Self::CompositionTime,
			api::Error::Script => Self::Script,
			api::Error::UnsupportedCodec => Self::UnsupportedCodec,
		}
	}
}

impl std::fmt::Display for Error {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::Short => "incomplete FLV input",
			Self::Header => "invalid FLV file header",
			Self::Tag => "invalid FLV tag type or stream ID",
			Self::PreviousSize => "incorrect FLV PreviousTagSize",
			Self::TooLarge => "FLV field too large",
			Self::Packet => "invalid or unsupported FLV media packet",
			Self::CompositionTime => "invalid FLV composition time",
			Self::Script => "invalid FLV script data",
			Self::UnsupportedCodec => "unsupported legacy FLV codec",
		})
	}
}
impl std::error::Error for Error {}

/// FLV v1 file header, preserving any extension after the fixed nine bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
	/// Whether audio tags are present in the file.
	pub audio: bool,
	/// Whether video tags are present in the file.
	pub video: bool,
	/// Bytes between the fixed header and `PreviousTagSize0`.
	pub extension: &'a [u8],
}

impl<'a> Header<'a> {
	/// Consume one file header including PreviousTagSize0. Errors leave the cursor unchanged.
	pub fn read(input: &mut &'a [u8]) -> Result<Self, Error> {
		let (audio, video, n) = header(input).map_err(Error::from_core)?;
		let (bytes, rest) = input.split_at(n);
		*input = rest;
		Ok(Self {
			audio,
			video,
			extension: &bytes[9..n - 4],
		})
	}

	/// Append a file header including PreviousTagSize0.
	pub fn write(self, out: &mut Vec<u8>) -> Result<(), Error> {
		out.extend_from_slice(&write_header(self.audio, self.video, self.extension.len()).map_err(Error::from_core)?);
		out.extend_from_slice(self.extension);
		out.extend_from_slice(&[0; 4]);
		Ok(())
	}
}

/// FLV v1 tag type, independent of codec support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TagKind {
	Audio = 8,
	Video = 9,
	Script = 18,
}

impl TryFrom<u8> for TagKind {
	type Error = Error;

	fn try_from(value: u8) -> Result<Self, Error> {
		match value {
			8 => Ok(Self::Audio),
			9 => Ok(Self::Video),
			18 => Ok(Self::Script),
			_ => Err(Error::Tag),
		}
	}
}

/// A validated tag body borrowing the original payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagBody<'a> {
	Audio(AudioMessage<'a>),
	Video(VideoMessage<'a>),
	Script(Script<'a>),
}

/// An FLV tag, borrowing the bare body. Framing is independent of codec support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag<'a> {
	/// Audio (8), video (9) or script data (18).
	pub kind: TagKind,
	/// Milliseconds including the extended timestamp byte.
	pub timestamp: u32,
	/// The complete bare audio, video, or script body.
	pub body: &'a [u8],
}

impl<'a> Tag<'a> {
	/// Consume one complete tag including its trailer. On any error the cursor is unchanged.
	pub fn read(input: &mut &'a [u8]) -> Result<Self, Error> {
		let (kind, timestamp, n) = tag(input).map_err(Error::from_core)?;
		let kind = TagKind::try_from(kind)?;
		let (bytes, rest) = input.split_at(n);
		*input = rest;
		Ok(Self {
			kind,
			timestamp,
			body: &bytes[11..n - 4],
		})
	}

	/// Validate the bare body using the tag's own type.
	pub fn parse_body(&self) -> Result<TagBody<'a>, Error> {
		match self.kind {
			TagKind::Audio => AudioMessage::parse(self.body).map(TagBody::Audio),
			TagKind::Video => VideoMessage::parse(self.body).map(TagBody::Video),
			TagKind::Script => Script::parse(self.body).map(TagBody::Script),
		}
	}

	/// Append a framed tag. The reserved stream ID is always zero.
	pub fn write(self, out: &mut Vec<u8>) -> Result<(), Error> {
		let (prefix, trailer) =
			write_tag(self.kind as u8, self.timestamp, self.body.len()).map_err(Error::from_core)?;
		out.extend_from_slice(&prefix);
		out.extend_from_slice(self.body);
		out.extend_from_slice(&trailer);
		Ok(())
	}
}

/// A script event and its encoded AMF0 argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Script<'a> {
	/// AMF0 event name, including `@setDataFrame` when that wrapper is present.
	pub name: &'a [u8],
	/// One AMF0 value, or the nested event name and value for `@setDataFrame`.
	pub argument: &'a [u8],
}

impl<'a> Script<'a> {
	/// Parse and validate one ScriptData body without copying it.
	pub fn parse(body: &'a [u8]) -> Result<Self, Error> {
		let n = api::script(body).map_err(Error::from_core)?;
		Ok(Self {
			name: &body[3..n],
			argument: &body[n..],
		})
	}

	/// Encode a validated ScriptData body.
	pub fn encode(self) -> Result<Vec<u8>, Error> {
		let prefix = write_script(self.name, self.argument).map_err(Error::from_core)?;
		Ok([prefix.as_slice(), self.name, self.argument].concat())
	}
}

/// Enhanced RTMP codec identifier. Unknown four-byte values are preserved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FourCC(pub [u8; 4]);

impl FourCC {
	pub const AVC1: Self = Self(*b"avc1");
	pub const HVC1: Self = Self(*b"hvc1");
	pub const VVC1: Self = Self(*b"vvc1");
	pub const AV01: Self = Self(*b"av01");
	pub const VP09: Self = Self(*b"vp09");
	pub const MP4A: Self = Self(*b"mp4a");
	pub const OPUS: Self = Self(*b"Opus");
	pub const FLAC: Self = Self(*b"fLaC");
	pub const MP3: Self = Self(*b".mp3");
}

/// Video frame type for every packet except metadata.
///
/// Raw or reserved frame types cannot be supplied to a coded packet.
///
/// ```compile_fail,E0308
/// use kodecs_flv::{FourCC, Tracks, VideoPacket};
/// let packet = VideoPacket::CodedFramesX {
///     frame_type: 5,
///     tracks: Tracks::Single { codec: FourCC::HVC1, data: b"frame" },
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameType {
	KeyFrame = 1,
	InterFrame = 2,
	DisposableInterFrame = 3,
	GeneratedKeyFrame = 4,
}

impl TryFrom<u8> for FrameType {
	type Error = Error;

	fn try_from(value: u8) -> Result<Self, Error> {
		match value {
			1 => Ok(Self::KeyFrame),
			2 => Ok(Self::InterFrame),
			3 => Ok(Self::DisposableInterFrame),
			4 => Ok(Self::GeneratedKeyFrame),
			_ => Err(Error::Packet),
		}
	}
}

/// The three frame-type bits preserved on enhanced video metadata.
///
/// The default is FFmpeg's 5 for [`Tracks::Single`]. Senders **must not** use
/// 5 for [`Tracks::OneTrack`], [`Tracks::ManyTracks`] or [`Tracks::ManyCodecs`].
/// Use `MetadataFrameType::try_from(1)?` for those layouts. E-RTMP v2 gives
/// the command frame type (5) precedence over the outer multitrack header.
/// For lossless round trips, parsing and encoding preserve even that combination.
///
/// ```compile_fail,E0423
/// use kodecs_flv::MetadataFrameType;
/// let invalid = MetadataFrameType(8);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MetadataFrameType(u8);

impl Default for MetadataFrameType {
	fn default() -> Self {
		Self(5)
	}
}

impl TryFrom<u8> for MetadataFrameType {
	type Error = Error;

	fn try_from(value: u8) -> Result<Self, Error> {
		if value > 7 {
			return Err(Error::Packet);
		}
		Ok(Self(value))
	}
}

impl MetadataFrameType {
	pub fn get(self) -> u8 {
		self.0
	}
}

/// The low four bits of a legacy AudioTagHeader (SoundRate, SoundSize and SoundType).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioFlags(u8);

impl TryFrom<u8> for AudioFlags {
	type Error = Error;

	fn try_from(value: u8) -> Result<Self, Error> {
		if value > 15 {
			return Err(Error::Packet);
		}
		Ok(Self(value))
	}
}

impl AudioFlags {
	pub fn get(self) -> u8 {
		self.0
	}
}

/// Video coded samples, excluding any signed 24-bit composition offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodedFrame<'a> {
	/// Milliseconds. Must be zero for codecs other than AVC, HEVC and VVC.
	pub composition_time: i32,
	pub payload: &'a [u8],
}

/// One explicitly identified record in a shared-codec message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Track<D> {
	pub id: u8,
	pub data: D,
}

/// One explicitly identified record with its own codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecTrack<D> {
	pub codec: FourCC,
	pub id: u8,
	pub data: D,
}

/// Enhanced RTMP track layout. Only video CodedFrames use [`CodedFrame`]
/// in place of a byte slice.
///
/// A single-track message has no track ID.
///
/// ```compile_fail,E0559
/// use kodecs_flv::{FourCC, Tracks};
/// let single: Tracks<'_> = Tracks::Single { codec: FourCC::OPUS, id: 7, data: b"sample" };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tracks<'a, D: Payload<'a> = &'a [u8]> {
	Single {
		codec: FourCC,
		data: D,
	},
	OneTrack {
		codec: FourCC,
		id: u8,
		data: D,
	},
	ManyTracks {
		codec: FourCC,
		tracks: TrackList<'a, Track<D>>,
	},
	ManyCodecs {
		tracks: TrackList<'a, CodecTrack<D>>,
	},
}

/// A nonempty list of tracks borrowed from a caller's slice or a validated
/// message. Iteration starts from the first track each time.
#[derive(Clone, Copy, Debug)]
pub struct TrackList<'a, T>(Source<'a, T>);

#[derive(Clone, Copy)]
enum Source<'a, T> {
	Slice(&'a [T]),
	Wire(api::Cursor<'a>),
}

impl<T: std::fmt::Debug> std::fmt::Debug for Source<'_, T> {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Slice(tracks) => f.debug_tuple("Slice").field(tracks).finish(),
			Self::Wire(cursor) => {
				let mut cursor = *cursor;
				f.debug_list().entries(std::iter::from_fn(|| cursor.next())).finish()
			}
		}
	}
}

impl<'a, T: DecodeTrack<'a>> TrackList<'a, T> {
	/// Borrow a nonempty slice for encoding.
	pub fn new(tracks: &'a [T]) -> Result<Self, Error> {
		if tracks.is_empty() {
			return Err(Error::Packet);
		}
		Ok(Self(Source::Slice(tracks)))
	}

	/// Read the records in wire order without copying payload bytes.
	pub fn iter(&self) -> impl Iterator<Item = T> + use<'a, T> {
		let mut source = self.0;
		std::iter::from_fn(move || match &mut source {
			Source::Slice(tracks) => {
				let (first, rest) = tracks.split_first()?;
				*tracks = rest;
				Some(*first)
			}
			Source::Wire(cursor) => {
				let (record, payload) = cursor.next()?;
				Some(T::decode_track(
					record.id,
					FourCC(record.codec),
					record.composition_time,
					payload,
				))
			}
		})
	}
}

impl<'a, T: DecodeTrack<'a> + PartialEq> PartialEq for TrackList<'a, T> {
	fn eq(&self, other: &Self) -> bool {
		self.iter().eq(other.iter())
	}
}

impl<'a, T: DecodeTrack<'a> + Eq> Eq for TrackList<'a, T> {}

// Map the same validated record into just the fields present on the wire.
#[expect(
	unnameable_types,
	reason = "only FLV track and payload types can implement the sealed conversions"
)]
mod sealed {
	use super::*;

	pub trait DecodeTrack<'a>: Copy {
		fn decode_track(id: u8, codec: FourCC, cts: i32, payload: &'a [u8]) -> Self;
	}

	impl<'a, D: Payload<'a>> DecodeTrack<'a> for Track<D> {
		fn decode_track(id: u8, _: FourCC, cts: i32, payload: &'a [u8]) -> Self {
			Self {
				id,
				data: D::decode(cts, payload),
			}
		}
	}

	impl<'a, D: Payload<'a>> DecodeTrack<'a> for CodecTrack<D> {
		fn decode_track(id: u8, codec: FourCC, cts: i32, payload: &'a [u8]) -> Self {
			Self {
				codec,
				id,
				data: D::decode(cts, payload),
			}
		}
	}

	pub trait Payload<'a>: Copy {
		fn decode(composition_time: i32, payload: &'a [u8]) -> Self;
		fn parts(self) -> (i32, &'a [u8]);
	}

	impl<'a> Payload<'a> for &'a [u8] {
		fn decode(_: i32, payload: &'a [u8]) -> Self {
			payload
		}

		fn parts(self) -> (i32, &'a [u8]) {
			(0, self)
		}
	}

	impl<'a> Payload<'a> for CodedFrame<'a> {
		fn decode(composition_time: i32, payload: &'a [u8]) -> Self {
			Self {
				composition_time,
				payload,
			}
		}

		fn parts(self) -> (i32, &'a [u8]) {
			(self.composition_time, self.payload)
		}
	}
}

use sealed::{DecodeTrack, Payload};

/// Borrow the records that the core validated.
fn parse_tracks<'a, D: Payload<'a>>(
	header: api::Tracks,
	cursor: api::Cursor<'a>,
	first: Record,
	payload: &'a [u8],
) -> Tracks<'a, D> {
	let codec = FourCC(header.codec);
	let data = D::decode(first.composition_time, payload);
	match header.layout {
		Layout::Single => Tracks::Single { codec, data },
		Layout::OneTrack => Tracks::OneTrack {
			codec,
			id: first.id,
			data,
		},
		Layout::ManyTracks => Tracks::ManyTracks {
			codec,
			tracks: TrackList(Source::Wire(cursor)),
		},
		Layout::ManyCodecs => Tracks::ManyCodecs {
			tracks: TrackList(Source::Wire(cursor)),
		},
	}
}

/// What the core makes of a header: how to write its records, its bytes and their count.
type Start = Result<(api::Tracks, [u8; 6], usize), api::Error>;

fn append<'a>(out: &mut Vec<u8>, header: api::Tracks, id: u8, data: impl Payload<'a>) -> Result<(), Error> {
	let (cts, payload) = data.parts();
	let (prefix, size) = write_track(header, out.len(), id, cts, payload.len()).map_err(Error::from_core)?;
	out.extend_from_slice(&prefix[..size]);
	out.extend_from_slice(payload);
	Ok(())
}

fn encode_tracks<'a, D: Payload<'a>>(
	start: impl FnOnce(Layout, [u8; 4]) -> Start,
	tracks: Tracks<'a, D>,
) -> Result<Vec<u8>, Error> {
	let (layout, codec) = match tracks {
		Tracks::Single { codec, .. } => (Layout::Single, codec),
		Tracks::OneTrack { codec, .. } => (Layout::OneTrack, codec),
		Tracks::ManyTracks { codec, .. } => (Layout::ManyTracks, codec),
		// Each record names its own.
		Tracks::ManyCodecs { .. } => (Layout::ManyCodecs, FourCC([0; 4])),
	};
	let (header, prefix, size) = start(layout, codec.0).map_err(Error::from_core)?;
	let mut out = prefix[..size].to_vec();
	match tracks {
		Tracks::Single { data, .. } => append(&mut out, header, 0, data)?,
		Tracks::OneTrack { id, data, .. } => append(&mut out, header, id, data)?,
		Tracks::ManyTracks { tracks, .. } => {
			for track in tracks.iter() {
				append(&mut out, header, track.id, track.data)?;
			}
		}
		Tracks::ManyCodecs { tracks } => {
			for track in tracks.iter() {
				let header = api::Tracks {
					codec: track.codec.0,
					..header
				};
				append(&mut out, header, track.id, track.data)?;
			}
		}
	}
	Ok(out)
}

/// Bare FLV or RTMP audio message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMessage<'a> {
	Legacy { flags: AudioFlags, packet: LegacyAudio<'a> },
	Enhanced(AudioPacket<'a>),
}

/// Legacy audio. MP3 has no AAC packet-type byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyAudio<'a> {
	AacSequenceStart(&'a [u8]),
	AacCodedFrames(&'a [u8]),
	Mp3(&'a [u8]),
}

/// Enhanced audio. All tracks in a message carry the same packet type.
///
/// Audio samples cannot carry a video composition time.
///
/// ```compile_fail,E0308
/// use kodecs_flv::{AudioPacket, CodedFrame, FourCC, Tracks};
/// let data = CodedFrame { composition_time: 1, payload: b"sample" };
/// let packet = AudioPacket::CodedFrames(Tracks::Single { codec: FourCC::OPUS, data });
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AudioPacket<'a> {
	SequenceStart(Tracks<'a>),
	CodedFrames(Tracks<'a>),
	SequenceEnd(Tracks<'a>),
	MultichannelConfig(Tracks<'a>),
}

impl<'a> AudioMessage<'a> {
	/// Validate a complete bare audio body, borrowing all payloads.
	pub fn parse(body: &'a [u8]) -> Result<Self, Error> {
		let (audio, header, cursor, first, payload) = api::audio(body).map_err(Error::from_core)?;
		Ok(match audio {
			api::Audio::Legacy(flags, packet) => {
				let data = payload;
				Self::Legacy {
					flags: flags.try_into()?,
					packet: match packet {
						api::LegacyAudio::AacSequenceStart => LegacyAudio::AacSequenceStart(data),
						api::LegacyAudio::AacCodedFrames => LegacyAudio::AacCodedFrames(data),
						api::LegacyAudio::Mp3 => LegacyAudio::Mp3(data),
					},
				}
			}
			api::Audio::Enhanced(packet) => {
				let tracks = parse_tracks(header, cursor, first, payload);
				Self::Enhanced(match packet {
					api::AudioPacket::SequenceStart => AudioPacket::SequenceStart(tracks),
					api::AudioPacket::CodedFrames => AudioPacket::CodedFrames(tracks),
					api::AudioPacket::SequenceEnd => AudioPacket::SequenceEnd(tracks),
					api::AudioPacket::MultichannelConfig => AudioPacket::MultichannelConfig(tracks),
				})
			}
		})
	}

	/// Encode one bare audio body, including its track headers.
	pub fn encode(self) -> Result<Vec<u8>, Error> {
		let (audio, tracks) = match self {
			Self::Legacy { flags, packet } => {
				let (codec, packet, data) = match packet {
					LegacyAudio::AacSequenceStart(data) => (FourCC::MP4A, api::LegacyAudio::AacSequenceStart, data),
					LegacyAudio::AacCodedFrames(data) => (FourCC::MP4A, api::LegacyAudio::AacCodedFrames, data),
					LegacyAudio::Mp3(data) => (FourCC::MP3, api::LegacyAudio::Mp3, data),
				};
				(api::Audio::Legacy(flags.get(), packet), Tracks::Single { codec, data })
			}
			Self::Enhanced(packet) => {
				let (packet, tracks) = match packet {
					AudioPacket::SequenceStart(tracks) => (api::AudioPacket::SequenceStart, tracks),
					AudioPacket::CodedFrames(tracks) => (api::AudioPacket::CodedFrames, tracks),
					AudioPacket::SequenceEnd(tracks) => (api::AudioPacket::SequenceEnd, tracks),
					AudioPacket::MultichannelConfig(tracks) => (api::AudioPacket::MultichannelConfig, tracks),
				};
				(api::Audio::Enhanced(packet), tracks)
			}
		};
		encode_tracks(|layout, codec| write_audio(audio, layout, codec), tracks)
	}
}

/// Bare FLV or RTMP video message.
///
/// Audio packets cannot be used as video packets.
///
/// ```compile_fail,E0308
/// use kodecs_flv::{AudioPacket, FourCC, Tracks, VideoMessage};
/// let audio = AudioPacket::MultichannelConfig(Tracks::Single { codec: FourCC::OPUS, data: b"config" });
/// let video = VideoMessage::Enhanced(audio);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoMessage<'a> {
	Legacy {
		frame_type: FrameType,
		packet: LegacyAvc<'a>,
	},
	Enhanced(VideoPacket<'a>),
}

/// Legacy AVC. The offset field is always zero for sequence start and end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegacyAvc<'a> {
	SequenceStart(&'a [u8]),
	CodedFrames(CodedFrame<'a>),
	SequenceEnd(&'a [u8]),
}

/// Enhanced video. Only CodedFrames can carry composition offsets, and
/// only Metadata can carry the full three-bit frame type.
///
/// CodedFramesX has an implicit zero offset.
///
/// ```compile_fail,E0308
/// use kodecs_flv::{CodedFrame, FourCC, FrameType, Tracks, VideoPacket};
/// let data = CodedFrame { composition_time: 1, payload: b"frame" };
/// let packet = VideoPacket::CodedFramesX {
///     frame_type: FrameType::KeyFrame,
///     tracks: Tracks::Single { codec: FourCC::AVC1, data },
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoPacket<'a> {
	SequenceStart {
		frame_type: FrameType,
		tracks: Tracks<'a>,
	},
	CodedFrames {
		frame_type: FrameType,
		tracks: Tracks<'a, CodedFrame<'a>>,
	},
	SequenceEnd {
		frame_type: FrameType,
		tracks: Tracks<'a>,
	},
	CodedFramesX {
		frame_type: FrameType,
		tracks: Tracks<'a>,
	},
	Metadata {
		frame_type: MetadataFrameType,
		tracks: Tracks<'a>,
	},
	Mpeg2TsSequenceStart {
		frame_type: FrameType,
		tracks: Tracks<'a>,
	},
}

impl<'a> VideoMessage<'a> {
	/// Validate a complete bare video body, borrowing all payloads.
	pub fn parse(body: &'a [u8]) -> Result<Self, Error> {
		let (video, header, cursor, first, payload) = api::video(body).map_err(Error::from_core)?;
		let (frame, packet) = match video {
			api::Video::Legacy(frame, packet) => {
				let data = CodedFrame::decode(first.composition_time, payload);
				return Ok(Self::Legacy {
					frame_type: frame.try_into()?,
					packet: match packet {
						api::LegacyAvc::SequenceStart => LegacyAvc::SequenceStart(data.payload),
						api::LegacyAvc::CodedFrames => LegacyAvc::CodedFrames(data),
						api::LegacyAvc::SequenceEnd => LegacyAvc::SequenceEnd(data.payload),
					},
				});
			}
			api::Video::Enhanced(frame, packet) => (frame, packet),
		};
		Ok(Self::Enhanced(match packet {
			api::VideoPacket::SequenceStart => VideoPacket::SequenceStart {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
			api::VideoPacket::CodedFrames => VideoPacket::CodedFrames {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
			api::VideoPacket::SequenceEnd => VideoPacket::SequenceEnd {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
			api::VideoPacket::CodedFramesX => VideoPacket::CodedFramesX {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
			api::VideoPacket::Metadata => VideoPacket::Metadata {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
			api::VideoPacket::Mpeg2TsSequenceStart => VideoPacket::Mpeg2TsSequenceStart {
				frame_type: frame.try_into()?,
				tracks: parse_tracks(header, cursor, first, payload),
			},
		}))
	}

	/// Encode one bare video body. Offsets must fit a signed 24-bit field
	/// and must be zero for codecs that do not signal a composition time.
	pub fn encode(self) -> Result<Vec<u8>, Error> {
		let (frame, packet, tracks) = match self {
			Self::Legacy { frame_type, packet } => {
				let (packet, (composition_time, payload)) = match packet {
					LegacyAvc::SequenceStart(data) => (api::LegacyAvc::SequenceStart, data.parts()),
					LegacyAvc::CodedFrames(data) => (api::LegacyAvc::CodedFrames, data.parts()),
					LegacyAvc::SequenceEnd(data) => (api::LegacyAvc::SequenceEnd, data.parts()),
				};
				let video = api::Video::Legacy(frame_type as u8, packet);
				return encode_tracks(
					|layout, codec| write_video(video, layout, codec),
					Tracks::Single {
						codec: FourCC::AVC1,
						data: CodedFrame {
							composition_time,
							payload,
						},
					},
				);
			}
			Self::Enhanced(VideoPacket::CodedFrames { frame_type, tracks }) => {
				let video = api::Video::Enhanced(frame_type as u8, api::VideoPacket::CodedFrames);
				return encode_tracks(|layout, codec| write_video(video, layout, codec), tracks);
			}
			Self::Enhanced(VideoPacket::SequenceStart { frame_type, tracks }) => {
				(frame_type as u8, api::VideoPacket::SequenceStart, tracks)
			}
			Self::Enhanced(VideoPacket::SequenceEnd { frame_type, tracks }) => {
				(frame_type as u8, api::VideoPacket::SequenceEnd, tracks)
			}
			Self::Enhanced(VideoPacket::CodedFramesX { frame_type, tracks }) => {
				(frame_type as u8, api::VideoPacket::CodedFramesX, tracks)
			}
			Self::Enhanced(VideoPacket::Metadata { frame_type, tracks }) => {
				(frame_type.get(), api::VideoPacket::Metadata, tracks)
			}
			Self::Enhanced(VideoPacket::Mpeg2TsSequenceStart { frame_type, tracks }) => {
				(frame_type as u8, api::VideoPacket::Mpeg2TsSequenceStart, tracks)
			}
		};
		let video = api::Video::Enhanced(frame, packet);
		encode_tracks(|layout, codec| write_video(video, layout, codec), tracks)
	}
}
