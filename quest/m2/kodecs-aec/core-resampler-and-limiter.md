# [M] Scaffold kodecs-aec with 48/16 kHz resampler, soft-knee limiter, and telemetry

## Goal

A native Rattle `kodecs-aec` crate (`release = false` in `.release-plz.toml`)
provides a zero-alloc 10 ms planar `f32` frame contract, live telemetry types,
a multi-band 48 kHz / 16 kHz splitter and resampler, and a transparent
soft-knee/lookahead limiter replacing hard `clamp(-1.0, 1.0)` clipping on
native and `wasm32 +simd128`, verified by a new `kodecs-aec-harness` crate and
fuzz targets.

Non-goals: AEC3 adaptive echo cancellation (`aec3-and-delay.md`); noise
suppression and AGC2 (`ns-and-agc2.md`); `moq-dev/moq` evaluation or crates.io
publishing (`eval.md`).

## Plan

Follow the epic's shared rules for BSD-3-Clause clean-room licensing, Rattle
MIR proof boundaries, `mir2rs` targets, zero per-frame heap allocations, and
release gating.

1. **Workspace scaffold & `release = false` hygiene**:
   - Add `kodecs-aec` and `kodecs-aec-harness` (`publish = false`, internal
     test/bench/metrics harness) to root `Cargo.toml` (`members` and
     `default-members`) inheriting workspace `edition`, `repository`,
     `rust-version`, and `lints`. Do **not** inherit workspace `license`
     (`MIT OR Apache-2.0`) on `kodecs-aec`: set `license = "BSD-3-Clause"` and
     include a `kodecs-aec/LICENSE` file (matching `kodecs-opus/Cargo.toml:5`
     and `kodecs-h265/Cargo.toml:6-7`) alongside every required BSD-3-Clause
     upstream notice; `kodecs-aec-harness` may keep `license.workspace = true`.
   - Add `kodecs-aec` with `release = false` in `.release-plz.toml` (not
     `publish = false` in `Cargo.toml`). Ensure `just/gate.just`'s `llms.txt`
     check (`just/gate.just:164-170`) skips `.release-plz.toml` `release = false`
     crates so unreleased `kodecs-aec` does not trip `just lint`.
   - Add `kodecs-aec` to `just clippy`'s `wasm32-unknown-unknown` compile gate.
2. **Core API, zero-alloc frame contract, and telemetry**:
   - Define the caller-owned 10 ms planar `f32` frame interface (supporting
     48 kHz, 32 kHz, and 16 kHz configurations, mono/stereo render and capture
     channels) with strict length checks and loud rejection of non-finite
     (`NaN`/`inf`) input samples without mutating filter state on error.
   - Define the live telemetry struct (`erle_db`, `delay_ms`,
     `echo_return_loss_db`, `saturated`) populated without heap allocation.
3. **Capture high-pass filter, 48 kHz / 16 kHz band splitting, and resampling**:
   - Implement a capture high-pass filter ahead of band splitting (matching
     `sonora 0.3.0`'s default `enforce_high_pass_filtering: true`) so microphone
     DC offset and sub-audible rumble never corrupt AEC3, AGC2, or limiter
     estimates.
   - Implement the 3-band / 2-band splitting and synthesis filterbank (48 kHz
     <-> 3x 16 kHz sub-bands and 32 kHz <-> 2x 16 kHz sub-bands) plus
     48 kHz <-> 16 kHz resampling in proven `#![total]` / `#![never_panics]`
     `.rt` modules using `f32` / `Simd<f32, N>` with precomputed filter
     coefficients and no 64-bit-only `core::*_faithful` intrinsics.
   - Verify flat passband response, stopband alias rejection, near-perfect
     analysis->synthesis reconstruction, and deterministic group delay across
     native SIMD and `wasm32 +simd128`.
4. **Transparent soft-knee / lookahead limiter**:
   - Implement a soft-knee/lookahead master and mic limiter in proven `.rt`
     modules (suitable both standalone for mixer/mic outputs in `moq-audio` and
     browser mixers, and as the final stage of the APM pipeline), capping peak
     amplitude below `1.0` smoothly without hard-clipping harmonics and setting
     telemetry `saturated` accurately.
5. **Verification**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux.
   - Verify bit-exact parity across interpreter, debug, release, ASan, `wasm32`
     (`+simd128` and scalar), SSE2/AVX2/NEON, and verify zero per-quantum heap
     allocations via `swole`.
   - Add unique-basename fuzz targets (`kodecs-aec/fuzz/fuzz_targets/aec_resample.rs`,
     `aec_limiter.rs`, discovered automatically by `.github/fuzz-targets.sh`)
     with `tests/fuzz.rs` replay.
   - Verify offline `cargo package` builds and passes tests with plain `cargo`
     and no `snek`, and `nix develop --command just ci` passes.

## Hosts

- linux - `just ci`, `kodecs-aec-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Related

- [#582](https://github.com/moq-dev/kodecs/issues/582) - part 1 of 4 (closes in `eval.md`)
