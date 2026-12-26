# Native Rattle audio front-end DSP: AEC3, NS, AGC2, and limiter (kodecs-aec)

## Goal

A proven native Rattle `kodecs-aec` crate provides WebRTC/Sonora-class acoustic
echo cancellation (AEC3), noise suppression (NS), adaptive gain control (AGC2),
transparent soft-knee/lookahead limiting, and 48 kHz / 16 kHz resampling behind
a thin Rust API shell targeting both native and `wasm32 +simd128` via `mir2rs`
with zero per-quantum heap allocations, passing local `[patch.crates-io]`
evaluation in `moq-dev/moq` before publishing to crates.io with plain `.rs`
materialized in the tarball so downstream `cargo` builds need no `snek` and no
network.

Non-goals: shipping `mir2js` or `mir2wasmgc` web backends (rejected by
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) in
`bbcd7c6a1`, where `mir2js` ran 540–640x slower than `simd128` and `mir2wasmgc`
refused SIMD loads from GC arrays); pulling MoQ concepts or Web Audio /
`wasm-bindgen` bindings into `kodecs`; publishing to crates.io before
`moq-dev/moq`'s evaluation returns a keep verdict.

## Plan

Imported from [#582](https://github.com/moq-dev/kodecs/issues/582) (following
the 2026-12-25 maintainer `/quest-plan` decision in `moq-dev/bench` to keep
reusable audio codecs and DSP as native-Rattle crates in `moq-dev/kodecs`
rather than maintaining a bespoke `moq`-side `wasm-bindgen` wrapper around
`sonora`) after the float-DSP feasibility spike
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) completed
in `kixel-ai/rattle2` commit `bbcd7c6a1`.

Settled (2026-12-26, maintainer, `/quest-import` of
[#582](https://github.com/moq-dev/kodecs/issues/582)):

- ✅ Plan `kodecs-aec` as a native-Rattle epic in `m2` split into four quests
  (`core-resampler-and-limiter`, `aec3-and-delay`, `ns-and-agc2`, and `eval`)
  gated on [kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md), targeting
  `mir2rs` native + `wasm32 +simd128` and holding `release = false` in
  `.release-plz.toml` until `moq-dev/moq` evaluation passes (rejected: bounded
  pilot quest deferring NS/AGC2; leaving `#582` untracked until `kodecs-aac`
  lands; closing `#582` and keeping `sonora`).

Shared rules for every quest in this epic:

- **Clean-room / licensing**: work strictly from published AEC3 / WebRTC APM
  algorithms and permissive BSD-3-Clause references (preserving every required
  upstream copyright and license notice), with zero external runtime
  dependencies and zero MoQ concepts or types.
- **Proven core, thin shell, and `mir2rs` web target**: implement resampling,
  limiting, PBFDAF/shadow/RES/delay estimation, NS, and AGC2 as `#![total]` /
  `#![never_panics]` `.rt` modules with zero `unsafe`, precomputed `f32` tables
  or polynomial/radix math (no 64-bit-only `core::*_faithful` intrinsics), and
  `targets = ["host", "asan", "wasm32", "armv7", "simd"]` in `snek.toml`. Keep
  handwritten Rust shell modules under per-module `#[forbid(unsafe_code)]`,
  isolate the generated `mir2rs` runtime, and state clearly in
  `kodecs-aec/README.md` what Rattle proves (bounds, overflow-freedom, and
  termination on MIR) versus what is verified numerically by the synthetic-RIR
  and AECMOS-48k differential harness.
- **Real-time `AudioWorklet` constraints**: every processing call operates on
  caller-owned 10 ms planar `f32` buffers with zero per-frame heap allocations
  (verified via `swole`) and rejects non-finite (`NaN`/`inf`) samples loudly
  without poisoning filter state. Expose a live telemetry struct (`erle_db`,
  `delay_ms`, `echo_return_loss_db`, `saturated`).
- **Offline crates.io packaging & release gating**: every quest preserves
  offline `cargo package` builds with plain `cargo` and no `snek`. Keep
  `kodecs-aec` listed with `release = false` in `.release-plz.toml` (not
  `publish = false` in `Cargo.toml`) until `eval.md` completes `moq-dev/moq`'s
  keep verdict.

## Hosts

- linux - `just ci`, `kodecs-aec-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs` materialization

## Related

- [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) - completed float-DSP (`f32`/`Simd<f32, N>`) and `wasm32 +simd128` feasibility spike (`bbcd7c6a1`)
- [Port kodecs-opus range coder, SILK, and CELT to native Rattle](/quest/m2/rattle-port/kodecs-opus.md) - sibling native-Rattle audio crate targeting `wasm32 +simd128`
- [#556](https://github.com/moq-dev/kodecs/issues/556) - sibling native-Rattle `kodecs-aac` audio codec
