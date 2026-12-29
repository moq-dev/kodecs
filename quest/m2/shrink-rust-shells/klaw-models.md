# [M] Expand klaw exhaustive state-machine models to kodecs-rtsp, kodecs-mp4, and kodecs-nvenc

## Goal

Add `klaw` (`0.8`) exhaustive state-machine and bounded-history model checks to
three remaining stateful crates that lack them—`kodecs-rtsp`, `kodecs-mp4`, and
`kodecs-nvenc` (matching the existing `klaw` models in `kodecs-srt`,
`kodecs-rtmp`, `kodecs-h264`, `kodecs-h265`, `kodecs-pipewire`, and
`kodecs-webrtc`)—mechanically verifying protocol state machines, error
poisoning, resource bounds, and mock GPU surface lifecycles across every
reachable interleaving.

Non-goals: `kodecs-mpegts` `klaw` models (paired with its shell-shrinking in
[kodecs-mpegts](/quest/m2/shrink-rust-shells/kodecs-mpegts.md)); requiring a
physical NVIDIA GPU (drive `kodecs-nvenc` through its existing offline mock
drivers `src/{cuda,decode,encode}/mock.rs`, so models run in `just ci` and
`just miri`).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit):

- ✅ Extend `klaw` exhaustive state-machine checks to `kodecs-rtsp`,
  `kodecs-mp4`, and `kodecs-nvenc` so stateful error-poisoning, timeout,
  recovery, and GPU-resource lifecycles are verified across all reachable
  interleavings (rejected: relying only on example-based unit tests and
  coverage fuzzing for these stateful engines).

1. **`kodecs-rtsp` `klaw` model**:
   - Model `Session` (`DESCRIBE` -> `SETUP` -> `PLAY` -> keepalive ->
     `TEARDOWN`, Basic/Digest auth challenge + single stale-nonce retry,
     interleaved `$` frames mid-response, backward clock clamps, timeout
     deadlines) and `Depacketizer` (sequence rollover, gaps, unfinished-frame
     discard, terminal `Error::State` poisoning after error).
2. **`kodecs-mp4` `klaw` model**:
   - Model `fmp4::Demux` / `fmp4::Stream` (arbitrary chunk splits,
     `set_defaults`, `finish()`, terminal `Error::State` poisoning on every
     error path) and `mp4::Writer` / `mp4::Repair` / `mp4::Indexer` (fragment
     append, truncated/interrupted file recovery, idempotent repair returning
     `None`, chapter retry on `finish`).
3. **`kodecs-nvenc` `klaw` model (over `src/{cuda,decode,encode}/mock.rs`)**:
   - Model `encode::Encoder` (`queue_depth` 1..N submit/receive interleavings,
     forced keyframes, bitrate retune, driver errors, drop draining) and
     `decode::Decoder` (access-unit submission, mid-stream resolution changes,
     driver errors, shared `cuda::Buffer` ownership and teardown) verifying no
     use-after-free, leaks, or stuck queues under both `just test` and
     `just miri kodecs-nvenc`.
4. **Profile optimization & verification**:
   - Add `kodecs-mp4.opt-level = 3`, `kodecs-rtsp.opt-level = 3`, and
     `kodecs-nvenc.opt-level = 3` under `[profile.dev.package]` in root
     `Cargo.toml` if needed to keep model tests fast (matching `kodecs-rtmp`,
     `kodecs-srt`, `kodecs-h264`, `kodecs-h265`).
   - Run `nix develop --command just ci` and `just miri kodecs-nvenc` on Linux,
     recording explored states/transitions and runtime in PR `## Validation`.

## Hosts

- linux - run `just ci` and `just miri kodecs-nvenc`.

## Related

- [shrink-rust-shells](/quest/m2/shrink-rust-shells/README.md)
- [x86-64-avx2-and-nvenc-fuzzing](/quest/m1/x86-64-avx2-and-nvenc-fuzzing.md) - complements `kodecs-nvenc` `klaw` models with mock-driver fuzzing
