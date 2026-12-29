# [M] Replace raw FLV tag/header primitives with audio/video typed enums

## Goal

Replace `kodecs-flv`'s raw `u8`/`bool` discriminants and flat invalid-combination
`MediaHeader` + `Track` structs with typed enums so audio-vs-video packet
mismatches, reserved video frame types (`0, 6, 7`), multi-track counts on
single-track layouts, nonzero track IDs on single/legacy tags, duplicated codec
FourCCs, and composition times on audio or non-CTS packets are unrepresentable at
compile time before `moq-dev/moq` adopts `kodecs-flv`.

Non-goals: adding AMF0 value deserialization (owned by `kodecs-rtmp::amf0`),
changing wire compatibility with FLV v1 or Enhanced RTMP v2, or rewriting the
proven Rattle framing math.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Replace `Tag.kind: u8` with `TagKind::{Audio, Video, Script}` and
  replace `Tracks::parse(video: bool, body)` with typed `AudioMessage::parse` /
  `VideoMessage::parse` (or `TagBody::parse(kind: TagKind, body)`)**, eliminating
  magic tag-type integers (`8`, `9`, `18`) and raw boolean audio/video flags
  (rejected: keeping `u8` / `bool` with runtime `Error::Tag`).
- ✅ **Split audio and video tag headers and payloads into disjoint typed
  structures**:
  - Replace raw `Media::Video(u8)` on non-`Metadata` video packets with a
    4-variant `FrameType` enum (`KeyFrame = 1`, `InterFrame = 2`,
    `DisposableInterFrame = 3`, `GeneratedKeyFrame = 4`), keeping `0, 5, 6, 7`
    completely unrepresentable on coded video packets; give `Metadata` its own
    dedicated raw 3-bit frame-type wrapper (`MetadataFrameType(u8)` validated to
    `0..=7`, defaulting to `5` for FFmpeg interop) because E-RTMP v2 tells
    receivers to ignore `FrameType` on `Metadata` and `kodecs-flv` preserves
    all eight values byte for byte (`kodecs-flv/src/tests.rs:458`).
  - Separate `AudioPacket` (`SequenceStart`, `CodedFrames`, `SequenceEnd`,
    `MultichannelConfig`) from `VideoPacket` (`SequenceStart`, `CodedFrames`,
    `SequenceEnd`, `CodedFramesX`, `Metadata`, `Mpeg2TsSequenceStart`) so
    audio-only and video-only variants can never be crossed.
  - Replace `MediaHeader::encode(tracks: impl IntoIterator<Item = Track<'a>>)`'s
    flat layout-plus-iterator shape with typed single- vs multi-track variants
    (`Legacy` with typed `LegacyAudio` / `LegacyAvc`, `Single { codec, data }`,
    `OneTrack { codec, id, data }`, `ManyTracks { codec, tracks }`,
    `ManyCodecs { tracks }`) where `codec` is never duplicated across header and
    track, `id` exists only on multitrack layouts, single-track variants take
    exactly one payload, and `composition_time: i32` is carried only on video
    coded-frame payloads (validating only the 24-bit signed range and codec
    CTS rules at encode time) (rejected: keeping one flat `MediaHeader` +
    `Track` cross-product with ~12 runtime checks in `write_track`).
- ✅ **Keep the Rust shell types cleanly mapped over the proven Rattle core**
  in `kodecs-flv/src/shell.rs` (stopping the re-export of raw `api::{Layout, Media}`
  from `src/lib.rs`); if simplifying `src/media.rt` alongside `shell.rs` deletes
  dead validation branches cleanly, re-prove with `just rattle-prove`.

### Implementation steps

1. **Typed framing and Enhanced RTMP models (`kodecs-flv/src/lib.rs`, `src/shell.rs`)**:
   - Export `TagKind::{Audio, Video, Script}`, `FourCC` (wrapping `[u8; 4]` with
     named constants `AVC1`, `HVC1`, `VVC1`, `AV01`, `VP09`, `MP4A`, `OPUS`,
     `FLAC`, `MP3`), `FrameType` (only the 4 coded-video frame types `1..=4`),
     `MetadataFrameType` (validated `0..=7`, preserving byte-exact round-trip of
     all eight E-RTMP v2 metadata frame types including FFmpeg's `5`),
     `AudioPacket`, `VideoPacket`, and typed borrowed parse/encode
     representations for audio, video, and script bodies (preserving zero-copy
     borrowing of input payloads and zero-allocation validation of peer track
     counts).
   - Provide `Tag::parse_body(&self) -> Result<TagBody<'a>, Error>` (or typed
     `AudioMessage::parse(body)` / `VideoMessage::parse(body)` / `Script::parse(body)`)
     so callers never pass an audio body to a video parser or vice versa.
   - Keep `Header::read` / `Tag::read` non-advancing on error and wire-identical
     for legacy FLV (AAC, MP3, AVC), Enhanced RTMP v2 single/multitrack, and
     `@setDataFrame` script bodies.

2. **Tests, fuzzers, docs, and verification**:
   - Add `compile_fail` doctests proving audio/video packets cannot be mixed and
     invalid frame types or single-track track-IDs cannot be constructed.
   - Update `kodecs-flv/src/tests.rs`, `kodecs-flv/fuzz/`,
     `kodecs-flv/README.md`, and root `llms.txt`.
   - If any `.rt` file changes, run `just rattle-prove` on Linux and commit
     updated `kodecs-flv/mir/` records.
   - Land with a `feat(kodecs-flv)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, unit tests, and doctests).

## Hosts

- linux - `just ci` and `just rattle-prove` (if `.rt` changes) run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
