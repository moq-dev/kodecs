# [M] Implement native Rattle noise suppression (NS) and AGC2 in kodecs-aec

## Goal

`kodecs-aec` provides spectral noise suppression (NS) and adaptive gain control
(AGC2) in proven native Rattle operating on zero-alloc 10 ms planar `f32`
buffers alongside the soft-knee limiter, verified for steady-state noise
suppression, speech preservation, gain leveling, and non-finite input safety on
native and `wasm32 +simd128`.

Non-goals: AEC3 adaptive echo cancellation (`aec3-and-delay.md`); full-pipeline
AECMOS-48k scoring, `moq-dev/moq` evaluation, or crates.io publishing
(`eval.md`).

## Plan

Follow the epic's shared rules for BSD-3-Clause clean-room licensing, Rattle
MIR proof boundaries, `mir2rs` targets, and zero per-quantum heap allocations.

1. **Spectral noise suppression (NS, sub-band)**:
   - Implement stationary and moderate non-stationary noise estimation on the
     split 16 kHz sub-bands (immediately after AEC3 and before band synthesis),
     speech presence probability, and smooth per-bin Wiener/MMSE attenuation in
     proven `#![total]` / `#![never_panics]` `.rt` modules using `f32` /
     `Simd<f32, N>` (no 64-bit-only `core::*_faithful` intrinsics), with
     configurable suppression aggressiveness and zero musical-noise artifacts
     on quiet voice segments.
2. **Adaptive Gain Control (AGC2, full-band after band synthesis)**:
   - Implement input speech-level estimation (VAD/RMS envelope tracking),
     adaptive digital gain controller with bounded slew rates and noise-floor
     gating (preventing background noise amplification during silence), and
     saturation protection operating on the reconstructed full-band signal
     after band synthesis and feeding directly into
     `core-resampler-and-limiter.md`'s soft-knee limiter (matching
     `sonora 0.3.0`'s post-synthesis AGC2 placement).
3. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux.
   - Add automated tests in `kodecs-aec-harness` covering stationary fan/pink/babble
     noise suppression (measuring SNR improvement and clean-speech distortion),
     quiet/loud speaker AGC2 convergence without silence pumping, rapid
     transient recovery, non-finite input rejection, and zero per-quantum heap
     allocations.
   - Add a fuzz target (`kodecs-aec/fuzz/fuzz_targets/aec_ns_agc2.rs`,
     discovered automatically by `.github/fuzz-targets.sh`) with `tests/fuzz.rs`
     replay.
   - Verify bit-exact parity across interpreter, `host`, `asan`,
     `wasm32 +simd128`, and scalar, offline `cargo package`, and
     `nix develop --command just ci`.

## Hosts

- linux - `just ci`, `kodecs-aec-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Scaffold kodecs-aec with 48/16 kHz resampler, soft-knee limiter, and telemetry](/quest/m2/kodecs-aec/core-resampler-and-limiter.md) - provides the crate scaffold, 10 ms planar frame contract, sub-band filterbank, and soft-knee limiter

## Related

- [#582](https://github.com/moq-dev/kodecs/issues/582) - part 3 of 4 (closes in `eval.md`)
- [Implement native Rattle AEC3 PBFDAF, shadow filter, RES, and delay alignment](/quest/m2/kodecs-aec/aec3-and-delay.md) - parallel sibling quest building on `core-resampler-and-limiter.md`
