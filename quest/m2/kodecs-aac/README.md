# Native Rattle AAC-LC / HE-AAC decoder and AAC-LC encoder (kodecs-aac)

## Goal

A proven native Rattle `kodecs-aac` crate provides clean-room AAC-LC, HE-AAC v1
(SBR), and HE-AAC v2 (PS) decoding plus AAC-LC encoding behind a thin Rust API
shell targeting both native and `wasm32` (`+simd128`) via `mir2rs`, passing
local `[patch.crates-io]` evaluation in `moq-dev/moq` before publishing to
crates.io with plain `.rs` materialized in the tarball so downstream `cargo`
builds need no `snek` and no network.

Non-goals: shipping `mir2js` or `mir2wasmgc` web backends (rejected by
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) in
`bbcd7c6a1`, where `mir2js` ran 540–640x slower than `simd128` and `mir2wasmgc`
refused SIMD loads from GC arrays); supporting 960-sample frames, coupling
channels, >8 channels, or non-LC core object types; pulling MoQ concepts into
`kodecs`; publishing to crates.io before `moq-dev/moq`'s evaluation returns a
keep verdict.

## Plan

Imported from [#556](https://github.com/moq-dev/kodecs/issues/556) after the
float-DSP feasibility spike
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) completed
in `kixel-ai/rattle2` commit `bbcd7c6a1` (`aac_bits_spike` and `aac_dsp_spike`,
recommending a go through `mir2rs` on native and `wasm32 +simd128`).

Settled (2026-12-25, maintainer, `/quest-plan` on
[#556](https://github.com/moq-dev/kodecs/issues/556)):

- ✅ Cover full codec scope—AAC-LC / HE-AAC v1 (SBR) / HE-AAC v2 (PS) decode
  plus AAC-LC encode—so `moq-dev/moq` can drop `@moq/libav`,
  `@kixelated/libavjs-webcodecs-polyfill`, `symphonia-codec-aac`, and
  `oxideav-aac` across both `@moq/browser` and `moq-audio` (rejected:
  decoder-only scope).
- ✅ Fix output sample rate and channel layout at `Decoder::new` from
  `AudioSpecificConfig` (handling GPAC's 1-bit-short explicit SBR/PS config
  without synthetic silent AU warmup; rejecting mid-stream shape shifts) with a
  zero-alloc planar and interleaved `f32` API.
- ✅ Follow `kodecs-h265`'s graduated-Rattle safety boundary—zero `unsafe` in
  `.rt` source with `#![total]` / `#![never_panics]` MIR proofs, isolated
  generated `mir2rs` runtime (checked on `wasm32`/32-bit, unchecked on 64-bit),
  plain `.rs` materialized in crates.io tarballs (rejected: requiring crate-root
  `#![forbid(unsafe_code)]` on the published crate).

Settled (2026-12-26, maintainer, `/quest-import` of
[#556](https://github.com/moq-dev/kodecs/issues/556) after `rattle2`
`bbcd7c6a1`):

- ✅ Go on `kodecs-aac` in native Rattle through `mir2rs` (native +
  `wasm32 +simd128`), split into four quests (`aac-lc-decoder`, `he-aac-sbr-ps`,
  `aac-lc-encoder`, and `eval`) gated on
  [kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md), holding
  `release = false` in `.release-plz.toml` until `moq-dev/moq` evaluation
  passes (rejected: decode-only first epic; deferring quest creation until
  `kodecs-h265-rattle.md` lands; no-go / closing `#556`).

Shared rules for every quest in this epic:

- **Clean-room discipline**: work strictly from ISO/IEC 14496-3, published
  papers, and permissive MIT (`oxideav-aac`) / Apache-2.0 (AOSP `libxaac`)
  references, preserving every copied copyright and license notice. Never read
  FFmpeg, FAAD2, or Symphonia source while writing `kodecs-aac` code;
  differential testing and benchmarking against FFmpeg 9.0 and ISO/IEC 14496-26
  conformance vectors are fine.
- **Proven core, thin shell, and `mir2rs` web target**: implement parsers,
  Huffman decoding, filterbanks, SBR/PS, and encoder kernels as `#![total]` /
  `#![never_panics]` `.rt` modules with zero `unsafe`, precomputed `f32` tables
  or polynomial/radix math (no 64-bit-only `core::*_faithful` intrinsics), and
  `targets = ["host", "asan", "wasm32", "armv7", "simd"]` in `snek.toml`. Keep
  handwritten Rust shell modules under per-module `#[forbid(unsafe_code)]`,
  isolate the generated `mir2rs` runtime, and state clearly in
  `kodecs-aac/README.md` what Rattle proves (bounds, overflow-freedom, and
  termination on 64-bit `core`/`alloc` MIR; `usize` 32/64-bit bounds in
  `kodecs-aac`) versus what is tested differentially (`f32` audio accuracy
  against `f64` reference / ISO/IEC 14496-26 / FFmpeg 9.0).
- **Offline crates.io packaging & release gating**: every quest preserves
  offline `cargo package` builds with plain `cargo` and no `snek`. Keep
  `kodecs-aac` listed with `release = false` in `.release-plz.toml` (not
  `publish = false` in `Cargo.toml`) until `eval.md` completes `moq-dev/moq`'s
  keep verdict.

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs` materialization

## Related

- [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) - completed AAC bitstream and `f32` FFT IMDCT/MDCT/QMF feasibility spike (`bbcd7c6a1`)
- [Port kodecs-opus range coder, SILK, and CELT to native Rattle](/quest/m2/rattle-port/kodecs-opus.md) - sibling native-Rattle audio codec targeting native and `wasm32 +simd128`
- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - sibling native-Rattle crate with the same pre-publish `moq` evaluation gate
- [kodecs-mp4](/quest/m2/kodecs-mp4/README.md) - sibling native-Rattle crate extracting raw `AudioSpecificConfig` bytes for `kodecs-aac`
