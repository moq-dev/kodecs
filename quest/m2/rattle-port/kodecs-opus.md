# [L] Port kodecs-opus range coder, SILK, and CELT to native Rattle

## Goal

Graduate `rattle/opus_range` and `rattle/comb` from `kixel-ai/rattle2` and port
`kodecs-opus`'s TOC/packet framing, range encoder/decoder, SILK, CELT,
multistream, and encoder/decoder cores to proven `#![total]` / `#![never_panics]`
native Rattle inside `kodecs-opus` behind a thin Rust API shell, keeping
bit-exact parity against libopus 1.6.1 / RFC 8251 vectors across native and
`wasm32` targets, zero external runtime dependencies, `BSD-3-Clause` libopus
notices, and offline crates.io `.rs` builds intact.

Non-goals: adding neural Opus features (DRED/OSCE/LACE/NoLACE); changing
`kodecs-opus`'s public API or `Error::InvalidPacket` semantics.

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Include `kodecs-opus` in the pure-Rust Rattle port plan, waiting on
  [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)'s
  float-DSP spike (`f32`/`Simd<f32, N>`, `wasm32` `simd128` without 64-bit-only
  `core::*_faithful` intrinsics, and proof turnaround) before porting CELT's
  float transforms and SILK's DSP.

Staged implementation (may split into sequential sub-quests or stacked PRs at
claim time — e.g. `range + framing + comb`, `SILK`, `CELT`, `encoder/multistream`):

1. **Graduate `rattle/opus_range` and `rattle/comb`**:
   - Graduate `rattle/opus_range` (replacing `kodecs-opus/src/safe/range/decoder.rs`)
     and `rattle/comb` (replacing `kodecs-opus/src/safe/celt/comb.rs`) from
     `kixel-ai/rattle2`, and port `range/encoder.rs`, `packet.rs`, `config.rs`,
     and `multistream.rs` into proven `#![total]` / `#![never_panics]` `.rt`
     modules with `targets = ["host", "asan", "wasm32", "armv7", "simd"]` where
     vectorized (avoiding 64-bit-only `core::*_faithful` intrinsics so `wasm32`
     builds stay clean).
2. **Port SILK and CELT decoder + encoder cores**:
   - Port `kodecs-opus/src/safe/silk/*` (fixed-point DSP, LSF/LPC, pitch, CNG,
     resampler, analysis/control) and `kodecs-opus/src/safe/celt/*` (MDCT, FFT,
     bands, CWRS, energy, LPC, pitch, rate, VQ, prefilter, decoder, encoder)
     plus `kodecs-opus/src/safe/{decoder,encoder/*,math}.rs` onto native Rattle
     `.rt` modules, proving bounds and termination in MIR while checking
     bit-exact numerical parity against libopus 1.6.1 / RFC 8251 vectors (the
     same proven-bounds + differential-numerical split used by `rattle/comb` and
     [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)).
   - Keep public API wrappers and `internals` benchmark hooks in thin Rust shell
     modules guarded with per-module `#[forbid(unsafe_code)]` (replacing
     crate-root `#![forbid(unsafe_code)]` if the isolated generated `mir2rs`
     runtime lives in-crate, per
     [rattle-port/README.md](/quest/m2/rattle-port/README.md)). Update
     `kodecs-opus/README.md` (including its crate-wide no-`unsafe` claim) to
     document the Rattle MIR-proven vs tested boundary while preserving
     `BSD-3-Clause` libopus attribution.
3. **Verification & shadow retirement**:
   - Prove all `.rt` modules via `snek` on x86-64 Linux, verify bit-exact parity
     with `kodecs-opus-harness` (RFC 8251 + libopus 1.6.1 conformance), run
     `nix develop --command just ci`, benchmark native x86-64/ARM64 NEON and
     `wasm32` `simd128` via `swole bench -p kodecs-opus`, and verify offline
     `cargo package` without `snek`.
   - File retirement of `rattle/opus_range` and `rattle/comb` in
     `kixel-ai/rattle2`.

## Hosts

- linux - `just ci`, `kodecs-opus-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Waiting

- kixel-ai/rattle2: float-DSP feasibility spike [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) reports `f32`/`Simd<f32, N>`, `wasm32`, and proof-turnaround findings for float audio codecs. Clear when [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) closes with its codegen/ergonomics report and any required `mir2rs` float-SIMD support lands.

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes shared `snek`, R2 MIR, and offline crates.io `.rs` materialization

## Related

- [Build static browser/WASM interactive demo suite for H.264, H.265, and Opus](/quest/m2/dx-and-demos/wasm-browser-demo.md) - gated on this port
- [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) - float-DSP Rattle spike calibrating `f32`/`Simd` and `wasm32` codegen for audio codecs
