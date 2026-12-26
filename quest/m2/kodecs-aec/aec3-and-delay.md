# [M] Implement native Rattle AEC3 PBFDAF, shadow filter, RES, and delay alignment

## Goal

`kodecs-aec` cancels acoustic echo in proven native Rattle via a partitioned
block frequency-domain adaptive filter (PBFDAF), shadow filter, residual echo
suppressor (RES), and delay-agnostic / clock-drift-tolerant render-reference
alignment on 10 ms planar `f32` buffers, verified across synthetic room impulse
responses, double-talk, non-linear speaker distortion, and delay jumps/clock
skew on native and `wasm32 +simd128`.

Non-goals: noise suppression and AGC2 (`ns-and-agc2.md`); end-to-end AECMOS-48k
scoring, `moq-dev/moq` evaluation, or crates.io publishing (`eval.md`).

## Plan

Follow the epic's shared rules for BSD-3-Clause clean-room licensing, Rattle
MIR proof boundaries, `mir2rs` targets, and zero per-quantum heap allocations.

1. **Delay-agnostic & drift-tolerant render buffer**:
   - Implement a bounded render-reference ring buffer, matched-filter delay
     estimator, and clock-drift handling for independent playback and capture
     clocks (handling sudden acoustic/OS buffering delay jumps and modest clock
     skew without resetting into audible echo bursts).
   - Report live estimated `delay_ms` and `echo_return_loss_db` through the
     telemetry struct.
2. **PBFDAF + shadow filter**:
   - Implement radix/FFT-based partitioned block frequency-domain adaptive
     filtering in proven `#![total]` / `#![never_panics]` `.rt` modules using
     `f32` / `Simd<f32, N>` (no 64-bit-only `core::*_faithful` intrinsics),
     pairing a main constrained filter with a faster-adapting shadow filter and
     explicit divergence/reset guards so double-talk never diverges the main
     filter.
   - Support mono and stereo/multichannel render references and per-channel
     echo cancellation for both mono and stereo capture (matching
     `core-resampler-and-limiter.md`'s frame contract and `sonora`'s
     `multi_channel_capture` default).
3. **Residual echo suppression (RES) & comfort noise**:
   - Implement spectral residual echo power estimation (including non-linear
     speaker saturation/distortion modeling), Wiener-like suppression gain with
     double-talk preservation, and smooth comfort-noise floor filling so
     suppressed echo does not cause harsh pumping or chop near-end speech.
   - Report live `erle_db` and echo-path saturation state in telemetry.
4. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux.
   - Add automated tests in `kodecs-aec-harness` covering:
     - Synthetic room impulse responses (short/long RT60) verifying convergence
       speed and ERLE.
     - Simultaneous double-talk verifying near-end speech preservation
       (offline SNR and spectral-distortion retention, no fake-ERLE ducking).
     - Stereo capture and stereo render per-channel echo cancellation.
     - Non-linear speaker clipping/distortion scenarios.
     - Mid-stream acoustic delay jumps and playback/capture clock skew.
     - Non-finite sample rejection and zero per-quantum heap allocations.
   - Add a fuzz target (`kodecs-aec/fuzz/fuzz_targets/aec_cancel.rs`,
     discovered automatically by `.github/fuzz-targets.sh`) with `tests/fuzz.rs`
     replay.
   - Verify bit-exact parity across interpreter, `host`, `asan`,
     `wasm32 +simd128`, and scalar, offline `cargo package`, and
     `nix develop --command just ci`.

## Hosts

- linux - `just ci`, `kodecs-aec-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Scaffold kodecs-aec with 48/16 kHz resampler, soft-knee limiter, and telemetry](/quest/m2/kodecs-aec/core-resampler-and-limiter.md) - provides the crate scaffold, 10 ms planar frame/telemetry contract, and multi-band splitting filterbank

## Related

- [#582](https://github.com/moq-dev/kodecs/issues/582) - part 2 of 4 (closes in `eval.md`)
- [Implement native Rattle noise suppression (NS) and AGC2 in kodecs-aec](/quest/m2/kodecs-aec/ns-and-agc2.md) - parallel sibling quest building on `core-resampler-and-limiter.md`
