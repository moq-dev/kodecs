# kodecs-flv

Read and write FLV v1 files or bare FLV tag bodies without doing I/O. An RTMP
receiver can parse an audio or video message directly. Configuration records
such as av1C and sample bytes stay borrowed and unchanged.

```rust
use kodecs_flv::{FourCC, FrameType, Header, Tag, TagBody, TagKind, Tracks, VideoMessage, VideoPacket};

let body = b"\x90av01\x81\x00\x0c\x00";
let video = VideoMessage::parse(body)?;
assert_eq!(video, VideoMessage::Enhanced(VideoPacket::SequenceStart {
    frame_type: FrameType::KeyFrame,
    tracks: Tracks::Single { codec: FourCC::AV01, data: &body[5..] },
}));
let encoded = video.encode()?;

let mut file = Vec::new();
Header { audio: false, video: true, extension: &[] }.write(&mut file)?;
Tag { kind: TagKind::Video, timestamp: 42, body: &encoded }.write(&mut file)?;
let mut input = file.as_slice();
assert!(Header::read(&mut input)?.video);
let tag = Tag::read(&mut input)?;
assert_eq!(tag.body, body);
assert_eq!(tag.parse_body()?, TagBody::Video(video));
assert!(input.is_empty());
# Ok::<(), kodecs_flv::Error>(())
```

For chunked input, read one header and then one tag at a time. On `Error::Short`,
retain the unread suffix and append more bytes. At EOF the header must have
been read and the suffix must be empty. Errors leave the cursor unchanged.
The file reader checks reserved bits, the zero stream ID, the initial zero
previous size and every tag trailer. It accepts data offsets through 64 KiB,
matching the original importer. The 24-bit size limit applies to each body.

File framing treats bodies as opaque. Call `Tag::parse_body` to validate a
framed tag, or `AudioMessage::parse`, `VideoMessage::parse` or `Script::parse`
for a bare RTMP message. Legacy audio preserves all four sound flags in
`AudioFlags` and distinguishes AAC configuration, AAC samples and MP3.
`LegacyAvc` carries a signed composition time only for coded frames.

## Enhanced RTMP

Each audio or video packet carries one `Tracks` layout. `Single` has one codec
and one payload. `OneTrack` adds an explicit track ID. `ManyTracks` shares one
codec, while `ManyCodecs` uses a `CodecTrack` for each ID. Both use a nonempty
`TrackList`. Parsing checks every track before returning and borrows the
original bytes. Use `tracks.iter()` to read records or `TrackList::new` to
borrow a slice for writing.

```rust
use kodecs_flv::{AudioMessage, AudioPacket, FourCC, Track, TrackList, Tracks};

let records = [
    Track { id: 5, data: b"x".as_slice() },
    Track { id: 6, data: b"y" },
];
let message = AudioMessage::Enhanced(AudioPacket::CodedFrames(Tracks::ManyTracks {
    codec: FourCC::OPUS,
    tracks: TrackList::new(&records)?,
}));
let body = message.encode()?;
assert_eq!(AudioMessage::parse(&body)?.encode()?, body);
# Ok::<(), kodecs_flv::Error>(())
```

Unknown enhanced FourCCs are preserved. Unsupported legacy codecs and ModEx
packets return errors. In `VideoPacket::CodedFrames`, each `CodedFrame` stores
sample bytes and a signed composition time in milliseconds. Offsets must fit
24 bits for AVC, HEVC and VVC and be zero for all other codecs.

Metadata preserves all eight frame-type values for byte-exact round trips.
Use `MetadataFrameType::default()` (FFmpeg's 5) only for `Single`. Senders
**must not** use 5 for `OneTrack`, `ManyTracks` or `ManyCodecs`. Use
`MetadataFrameType::try_from(1)?` for those layouts. In
[E-RTMP v2](https://github.com/veovera/enhanced-rtmp/blob/main/docs/enhanced/enhanced-rtmp-v2.md#enhanced-video),
receivers check for a command frame (5) before reading the multitrack
header, so they can miss the metadata entirely.

## Script data

`Script` covers the FLV AMF0 event-name/value form and the RTMP
`@setDataFrame` wrapper around `onMetaData`. It checks value structure to a
depth of 16 containers and leaves field interpretation to the caller. Use a
general AMF0 decoder for RTMP data messages with several arguments, such as
`|RtmpSampleAccess`.

## Verification

Rattle proves termination and absence of panics for the native MIR of
`src/file.rt`, `src/media.rt` and `src/script.rt`, which choose every packet
type and layout and validate every record before the Rust adapters see one.
It also proves that script nesting stays within its 16 containers, that no
written message passes the 24-bit size limit, and that `read_track` and
`write_track` agree with one description of a record's bytes
(`specs/Lib.antt`), so a parsed record encodes to the bytes it came from.
The proof excludes the translation to Rust, generated runtime, safe slice and
allocation adapters and message headers' wire compatibility. Tests, bounded
`klaw` models of tracks and script values and fuzz targets check those
separately. Git builds emit Rust from the recorded MIR. The packaged crate
includes the generated source and builds offline with plain Cargo.

All of the core is certified with `specs/Allows.antt` as `no_more`. Its MIR
permits no heap allocation or system call.
