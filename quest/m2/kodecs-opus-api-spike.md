# [M] Spike: Expose zero-alloc Packet, typed config, and infallible controls in kodecs-opus

## Goal

Implement as a breaking spike and evaluate while and after implementing whether exporting `kodecs-opus`'s zero-alloc `packet::Packet<'a>` and multistream iterator, removing 8 bogus `Result`s on infallible controls, typing `SampleRate`/`Channels` and construction-validated `Mapping`, splitting `conceal`/`conceal_float` from `decode(&[], pcm)`, and renaming `internals` to `_internals` eliminates ~120 LOC of duplicated RFC 6716 parsing in `moq-audio` and prevents `internals` from forcing future breaking releases.

Build the full breaking change in a draft PR (no compatibility shims), verify against `moq-audio` via an untracked `[patch.crates-io]` override (never committed) plus `just ci` and `just reference` (keeping bit-exactness with scalar libopus 1.6.1), report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: changing scalar libopus 1.6.1 operation order or SIMD bit-exactness, or moving `moq-mux`'s `OpusHead`/`OpusTags` config helpers (tracked in [moq-dev/kodecs#543](https://github.com/moq-dev/kodecs/issues/543)).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike and evaluate the implemented shape + `moq-audio` diff before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Batch [moq-dev/kodecs#513](https://github.com/moq-dev/kodecs/issues/513)'s `internals` -> `_internals` feature rename into this breaking release alongside [kodecs-h264-api-spike](/quest/m2/kodecs-h264-api-spike.md) so `cargo-semver-checks` skips it and each crate takes one breaking bump (rejected: leaving `#513` separate). Once both `kodecs-opus` and `kodecs-h264` land this rename, close `#513` (if the sibling quest already landed, add `Closes #513` to the PR).

Changes to build and evaluate:

1. **Zero-alloc packet inspection** (`kodecs-opus/src/safe/packet.rs:77-195`, `multistream.rs:251`, `lib.rs`):
   - Export `packet::Packet<'a>` (`parse(&'a [u8])`, `toc()`, `frames()` zero-alloc iterator, `samples_per_frame(SampleRate)`, `sample_count(SampleRate)`, `is_dtx()`), plus the multistream self-delimited sub-packet iterator (`packet::multistream_packets` / `Packet::multistream`), deleting `frame_sizes` (`Vec<usize>` per packet) if `Packet::frames()` supersedes it cleanly.
   - Verify `moq-audio/src/opus.rs:135-255` can delete its ~120 LOC hand-rolled RFC 6716 self-delimited parser using this API.
2. **Remove bogus `Result`s on infallible controls** (`kodecs-opus/src/safe/encoder/mod.rs:236-295`, `multistream.rs:114,242`):
   - Make `Encoder::{bitrate, set_signal, set_dtx, in_dtx, lookahead, reset}` and `Decoder::{set_gain, reset}` return their values directly (no `Result`).
3. **Typed sample rate, channels, validated `Mapping`, and explicit concealment** (`kodecs-opus/src/safe/config.rs:6`, `encoder/`, `multistream.rs`):
   - Export `SampleRate` (with `TryFrom<u32>` and `as_hz() -> u32`) and `Channels::{Mono, Stereo}` for `Encoder::new` and `Decoder::new`.
   - Validate `Mapping` at construction (`Mapping::new(...) -> Result<Self, Error>`) instead of deferring invalid stream/coupled/channel counts to `Decoder::multistream`.
   - Split `Decoder::conceal` / `Decoder::conceal_float` (and/or `decode_missing`) from `decode(&[], pcm)` so passing an empty slice by mistake cannot silently synthesize PLC audio; verify `decode(&[], pcm)` is refused with an error or takes a non-empty packet / explicit `Packet<'_>`.
4. **Rename `internals` feature to `_internals`** (`kodecs-opus/Cargo.toml`, `kodecs-opus/src/lib.rs`, `kodecs-opus-harness/`, benches):
   - Rename `internals` to `_internals` per [moq-dev/kodecs#513](https://github.com/moq-dev/kodecs/issues/513) and verify both `just semver` and `release-plz` ignore `_internals` while still catching real public breaks.
5. **Verify & evaluate**:
   - Update tests, `kodecs-opus-harness`, benchmarks, and `opus_decode`/`opus_encode` fuzz targets; run `nix develop --command just ci` and `just reference`.
   - Test `moq-audio/src/opus.rs` against an untracked `[patch.crates-io]` override to confirm the ~120 LOC deletion and zero regressions.
   - Report in the draft PR: net LOC delta (`kodecs-opus` + `moq-audio`), before/after call-site diffs, bug classes eliminated, and any friction discovered, then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Related

- [#513](https://github.com/moq-dev/kodecs/issues/513) - rename `internals` to `_internals` in both `kodecs-opus` and `kodecs-h264`
- [kodecs-h264 API spike](/quest/m2/kodecs-h264-api-spike.md) - sibling crate taking the same `_internals` rename
