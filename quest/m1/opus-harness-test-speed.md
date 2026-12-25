# [S] Cut kodecs-opus-harness test CPU and critical-path wall time

## Goal

Eliminate redundant `opus_compare` subprocess spawns, dead `LibopusSimd`/`LibopusContracted` test runs, single-threaded `encode_random` execution, and low dev `opt-level` in `kodecs-opus-harness` (70% of workspace test CPU: 277.4 CPU-s / 20.06s parallel critical path) while preserving 100% bit-exact `KodecsOpus == Libopus(1.6.1)` verification on all RFC 8251 vectors, streams, controls, and random inputs.

Non-goals: weakening bit-exact verification against C `libopus 1.6.1`, removing `LibopusSimd` from `benches/opus.rs`, or removing `opus_compare` from `examples/report.rs`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` test-pruning audit):

- ✅ Gate `opus_compare` on `pcm != expected_i16`, drop `LibopusSimd` from `Implementation::CHECKED` and delete `LibopusContracted`/`Oracle::Close` test machinery, parallelize `encode_random`, and raise dev `opt-level` (rejected: keeping `LibopusSimd`/`LibopusContracted` in `CHECKED` for pre-calibrated `Oracle::Close`; keeping unconditional 24× `opus_compare` subprocesses).
- ✅ Breaking changes to internal harness types (or public APIs where beneficial) are allowed.

Since [moq-dev/kodecs#458](https://github.com/moq-dev/kodecs/pull/458) deleted `kodecs-opus`'s AVX2 path and forbade `unsafe`, `kodecs-opus` is 100% `Oracle::Exact`, leaving `LibopusSimd` in `CHECKED` and `LibopusContracted` (`benches/opus.rs:66` explicitly skips it) as dead test-only overhead.

Implementation:

1. **Gate `opus_compare` in `kodecs-opus-harness/tests/vectors.rs`** (lines 35–49):
   - Change line 41 from `if implementation == Implementation::KodecsOpus || pcm != expected_i16` to run `vectors::compare` only when `pcm != expected_i16`. Whenever `KodecsOpus` matches C `libopus 1.6.1` bit-for-bit (`Diff::exact()`), `pcm == expected_i16` is guaranteed, eliminating 24 multi-second `opus_compare` subprocess spawns (~150+ CPU-s / 20.06s critical path) while keeping `final_range` and exact PCM checks on all 12 vectors × mono/stereo and keeping `vectors::compare` working for `examples/report.rs` and any non-exact divergence.
2. **Drop `LibopusSimd` from `CHECKED` and delete `LibopusContracted` + `Oracle::Close` test machinery**:
   - In `kodecs-opus-harness/src/lib.rs` (lines 135–174): remove `LibopusSimd` from `Implementation::CHECKED`, remove `Implementation::LibopusContracted`, and remove `Oracle::Close` if unused (keep `LibopusSimd` for `benches/opus.rs`).
   - In `kodecs-opus-harness/build.rs` (lines 42–50) and `src/libopus.rs`: stop compiling `opus-1.6.1-contracted` (saves a full C `libopus` build on aarch64) and drop `Build::Contracted` + `benches/opus.rs:66`'s skip check.
   - Delete `kodecs-opus-harness/tests/decode.rs` lines 137–159 (`simd_libopus_is_close_not_exact`) and `kodecs-opus-harness/tests/encode.rs` lines 38–56 (`close_rejects_degraded_encodes` plus its dead `close()`/`reference()` helpers at lines 58–165).
   - Keep all protected `"good tests"`: `tests/encode.rs::packets_match_libopus`, `tests/decode.rs::streams_match_libopus`, `tests/random.rs::random_packets_match_libopus`, `tests/encode_mono_latch.rs::multi_frame_packets_recover_stereo`, `tests/vectors.rs::rfc8251`, and `kodecs-opus/tests/alloc.rs::small_worker_stack`.
3. **Parallelize `encode_random` and `encode`, and tune dev `opt-level`**:
   - Parallelize `kodecs-opus-harness/tests/encode_random.rs` (lines 6–96, currently 11.50 s single-threaded wall time; 32.4 s on Windows) and `kodecs-opus-harness/tests/encode.rs::packets_match_libopus` (lines 13–36, currently running its 15 mono/stereo `SPECS` serially — 9.19 s Linux / 22.0 s Windows) across threads with `std::thread::scope`.
   - Benchmark raising `kodecs-opus.opt-level` from `1` to `3` (or `2`) and adding `kodecs-opus-harness.opt-level = 3` (or `2`) in `Cargo.toml` (line 69); keep the setting that minimizes total uncached `just test kodecs-opus-harness` build+run wall time.
4. Verify with `nix develop --command just ci` (and `cargo bench -p kodecs-opus-harness --no-run` + `cargo build -p kodecs-opus-harness --examples`) and report before/after test count, LoC, CPU time, and uncached `just test` wall time in PR `## Validation`.
