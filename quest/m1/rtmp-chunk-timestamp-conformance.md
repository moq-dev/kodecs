# [S] Fix RTMP chunk serializer backward-timestamp wrapping and Type 0 to Type 3 interop

## Goal

Fix `kodecs-rtmp`'s `ChunkSerializer` so backward timestamps emit Type 0 (`Full`) headers per RTMP 1.0 §5.3.1.2.1 instead of wrapping to `+49.7`-day Type 1/2 extended deltas, and avoid emitting Type 3 (`Empty`) headers directly after Type 0 for non-zero deltas so receivers that diverge from §5.3.1.2.4 (resetting delta to 0 on Type 0) decode the same timestamps — while keeping `ChunkDeserializer` compliant with RTMP 1.0 §5.3.1.2.4 and `kodecs-rtmp/src/fuzz/chunk.rs`, with zero breaking Rust API changes.

Non-goals: altering `ChunkDeserializer`'s RTMP §5.3.1.2.4 Type 3-after-Type 0 behavior (`10 -> 20` in `deserializer/test.rs:300-312` and `fuzz/chunk.rs:225,250` follow §5.3.1.2.4), rewriting `ChunkDeserializer` for throughput ([Rewrite kodecs-rtmp chunk deserializer and replace Io::outgoing with zero-copy vectored TX](/quest/m2/kodecs-rtmp-throughput.md)), or editing `rattle/kodecs_rtmp_wire` directly from this repo (tracked upstream in [kixel-ai/rattle2#381](https://github.com/kixel-ai/rattle2/issues/381)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit; revised after Round 1 review):

- ✅ Fix backward-timestamp Type 0 fallback and serializer-only Type 3-after-Type 0 avoidance in `kodecs-rtmp/src/chunk_io/serializer.rs` in `m1`, keeping `ChunkDeserializer` strictly compliant with RTMP 1.0 §5.3.1.2.4 (rejected: changing `ChunkDeserializer` to reset delta to 0 after Type 0, which violates §5.3.1.2.4 and breaks compliant Type 0 -> Type 3 peers and `fuzz/chunk.rs`; waiting for `m2` Rattle graduation).

Culprit: inherited from initial `rml_rtmp` import (`kodecs-rtmp/src/chunk_io/serializer.rs`, carried through [moq-dev/kodecs#470](https://github.com/moq-dev/kodecs/pull/470) / [moq-dev/kodecs#509](https://github.com/moq-dev/kodecs/pull/509)).

Root causes (`kodecs-rtmp/src/chunk_io/serializer.rs:141-163, 197-212`, `time.rs:88-93`):

1. **Backward timestamps wrapped into `+49.7`-day Type 1/2 extended deltas**: `delta = (header.timestamp - previous.timestamp).value` wraps modulo $2^{32}$, so any backward timestamp (e.g. `1000 -> 967`, or resetting a sequence header to `0`) produces `delta = 0xffff_ffdf` (`4,294,967,263 ms`) and emits a Type 1 or Type 2 chunk with an extended 32-bit delta instead of a Type 0 (`Full`) header (violating RTMP 1.0 §5.3.1.2.1). Non-wrapping 64-bit RTMP peers (FFmpeg, OBS, SRS) advance the stream clock by 49.7 days and lose A/V sync.
2. **Serializer emitting Type 3 directly after Type 0 (interop hardening)**: when Message 1 is Type 0 at `ts = 20` and Message 2 is equal-size at `ts = 40`, `delta == 20 == previous.timestamp_field`, so `get_header_format` emits Type 3 (`Empty`). While RTMP §5.3.1.2.4 defines that Type 3's delta as `20`, common real-world receivers (FFmpeg/librtmp/SRS) reset delta to `0` on Type 0 and silently decode Message 2 as `ts = 20` instead of `40`. Emitting Type 2 (`TimeDeltaOnly`) instead costs 3 bytes once per stream and works identically on both §5.3.1.2.4-compliant and zero-delta receivers.

Changes:

1. **Emit Type 0 on backward timestamps and avoid Type 3 directly after Type 0 (`kodecs-rtmp/src/chunk_io/serializer.rs:141-212`)**:
   - Track whether the previous chunk on each CSID was `ChunkHeaderFormat::Full` (Type 0).
   - Force `ChunkHeaderFormat::Full` (Type 0) whenever `header.timestamp.value < previous.timestamp.value` (handling both backward steps and 32-bit rollover cleanly with 64-bit RTMP receivers without ever writing a `0xffff_ffxx` extended delta).
   - When the previous chunk on that CSID was `ChunkHeaderFormat::Full` and `delta != 0`, emit `ChunkHeaderFormat::TimeDeltaOnly` (Type 2) instead of `ChunkHeaderFormat::Empty` (Type 3) when length/type/stream match, so the delta is written explicitly on the wire before any subsequent Type 3 compression.
   - Leave `ChunkDeserializer`, `kodecs-rtmp/src/chunk_io/deserializer/test.rs`, and `kodecs-rtmp/src/fuzz/chunk.rs` untouched so receiving §5.3.1.2.4-compliant Type 3 after Type 0 keeps working.
2. **Verification**:
   - Add unit tests in `kodecs-rtmp/src/chunk_io/serializer/test.rs` asserting: backward steps `1000 -> 967` and `1000 -> 0` emit Type 0 (`Full`), never Type 1/2 with an extended delta; equal-size messages at `ts = 20, 40, 60` emit Type 0 -> Type 2 -> Type 3 (never Type 0 -> Type 3); and round-trip through `ChunkDeserializer` matches every timestamp.
   - Run `nix develop --command just ci`, `klaw` RTMP models, and `nix develop --command just interop` against FFmpeg (adding an FFmpeg interop test case exercising equal-size messages starting at `ts > 0` and backward timestamp steps).

## Related

- [Port kodecs-rtmp wire layer and session state machines to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - must preserve backward-timestamp Type 0 fallback and serializer Type 0 -> Type 2 hardening in graduated `kodecs_rtmp_wire`
- [Rewrite kodecs-rtmp chunk deserializer and replace Io::outgoing with zero-copy vectored TX](/quest/m2/kodecs-rtmp-throughput.md) - edits `chunk_io/serializer.rs`
- [kixel-ai/rattle2#381](https://github.com/kixel-ai/rattle2/issues/381) - matching upstream serializer fix in `rattle/kodecs_rtmp_wire`
