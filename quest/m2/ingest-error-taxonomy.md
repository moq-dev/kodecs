# [S] Expose structured error causes in kodecs-mpegts and kodecs-rtmp

## Goal

Add structured, matchable error variants to `kodecs-mpegts::Error` and `kodecs-rtmp::Error` (both already `#[non_exhaustive]`, so strictly non-breaking) so `moq-mux`, `moq-rtmp`, and downstream ingest callers can distinguish resource/budget limits, missing video timing anchors, elementary-stream parser failures, and wire corruption without matching opaque `String` messages or downcasting `Box<dyn Error>`.

Non-goals: changing `kodecs-opus::Error` (verified `kodecs-opus/src/safe/` mirrors C libopus 1.6.1 bit-for-bit, SILK/CELT never fail on corrupt range bits, and `moq-audio/src/opus.rs:90` matches `Error::InvalidPacket` directly), breaking `kodecs-vaapi::decode::DecodeError` (bundled into [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md)), or changing `kodecs-h264::decode::Error` (owned by [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` audit):

- ✅ Keep changes strictly additive on `#[non_exhaustive]` `kodecs_mpegts::Error` and `kodecs_rtmp::Error`, drop `kodecs-opus` error changes (libopus parity + `moq-audio` exact `InvalidPacket` check), and keep breaking `kodecs-vaapi` `DecodeErrorKind` bundled with `m2/hw-async-pipeline/vaapi.md` (rejected: breaking `kodecs-mpegts`/`kodecs-rtmp` error enums; splitting `kodecs_opus::Error::InvalidPacket`).

Root causes:

1. `kodecs-mpegts/src/error.rs:4-29`, `video/timing.rs:109-137,165-170,217,250-258,313`, `release_clock.rs:375`: H.264/H.265 elementary-stream parse errors (`kodecs_h264::Error` / `kodecs_h265::Error`) are converted with `.to_string()` into `Error::Malformed(String)`, missing POC timing anchors (`video/timing.rs:109,119`) collapse into `Error::Malformed(String)`, and excessive unanchored MPEG-TS bytes between PCR samples (`release_clock.rs:375`) collapse into `Error::Unsupported(String)`.
2. `kodecs-rtmp/src/error.rs:11-18,76-85`: `From<ChunkDeserializationError>` and `From<MessageDeserializationError>` collapse peer resource limits (`ChunkStreamLimit`, `AssemblyLimit`, `InputLimit`, plus the pending protocol-reply limit from [Bound kodecs-rtmp per-read reply amplification and fix connect description overflow](/quest/m1/rtmp-adversarial-bounds.md)), unsupported AMF0 markers, and wire corruption into one opaque `Error::Malformed(Box<dyn std::error::Error + Send + Sync>)`.

Implementation:

1. **`kodecs-mpegts` structured error variants** (`kodecs-mpegts/src/error.rs`, `video/timing.rs`, `release_clock.rs`):
   - Add typed variants to `#[non_exhaustive] pub enum Error` (preserving `Clone + Debug + Display + std::error::Error` and keeping existing `Malformed(String)` and `Unsupported(String)` intact for semver):
     - `MissingTimestampAnchor` (when a video access unit lacks PTS and has no signalled proportional POC clock or anchor at `video/timing.rs:109,119`).
     - `Limit(LimitKind)` or `Limit(&'static str)` (for peer buffer/spacing ceilings such as too much data between PCR samples at `release_clock.rs:375`).
     - Typed video-timing elementary-stream failure variant carrying a **`kodecs-mpegts`-owned** kind enum (e.g., `VideoTimingKind` distinguishing parameter-set vs slice-header vs missing-picture / unsupported-multilayer timing failures, plus the formatted detail string) — **do NOT wrap `kodecs_h264::Error` or `kodecs_h265::Error` directly** in a public `kodecs_mpegts::Error` variant, because both codec crates are internal dependencies today with planned `m2` breaking releases ([kodecs-h264-api-spike.md](/quest/m2/kodecs-h264-api-spike.md), [kodecs-h265-rattle.md](/quest/m2/kodecs-h265-rattle.md)) and exposing their types publicly would force breaking bumps in `kodecs-mpegts` on every codec break.
   - Keep `kodecs-mpegts` internal-only in `moq-mux` per downstream `moq-dev/moq` (`quest/0.24/kodecs-mpegts.md`) and verify `kodecs-mpegts`'s existing `damage`/demux/fuzz tests still pass.
2. **`kodecs-rtmp` typed limit & unsupported separation** (`kodecs-rtmp/src/error.rs`, `io.rs`):
   - Add `#[non_exhaustive] pub enum Limit` (covering `ChunkStreams`, `IncompleteMessages`, `UndecodedInput`, `PendingReplies`) and `Error::Limit(Limit)` on `#[non_exhaustive] pub enum Error`.
   - Map `ChunkDeserializationError::{ChunkStreamLimit, AssemblyLimit, InputLimit}` (and the pending-reply limit if [Bound kodecs-rtmp per-read reply amplification and fix connect description overflow](/quest/m1/rtmp-adversarial-bounds.md) has landed) to `Error::Limit(...)` instead of `Error::Malformed(Box<dyn Error>)`, leaving `Error::Malformed` for actual wire-format corruption.
   - Where `Amf0DeserializationError` reports an unsupported AMF0 marker vs corrupt bytes, check whether separating `Error::Unsupported` adds clarity for `moq-rtmp` logging/metrics without misclassifying truncated or corrupt AMF0.
3. **Verification**:
   - Add unit tests matching the new typed variants directly on both `kodecs-mpegts` and `kodecs-rtmp` (and update any tests that previously matched `Error::Malformed(_)` for limit breaches).
   - Run `nix develop --command just ci` and `nix develop --command just semver` (confirming zero semver breaks on crates.io baselines).

## Related

- [Bound kodecs-rtmp per-read reply amplification and fix connect description overflow](/quest/m1/rtmp-adversarial-bounds.md) - introduces the pending protocol-reply bound that maps to `Error::Limit`
- [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - owns breaking `kodecs-vaapi` `DecodeErrorKind` replacement
- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - owns `kodecs-h264` `decode::Error` taxonomy
- [Remove thiserror from 1-2 error crates and disable tracing-attributes](/quest/m2/dep-trim/proc-macros-and-thiserror.md) - also edits `kodecs-mpegts/src/error.rs`
