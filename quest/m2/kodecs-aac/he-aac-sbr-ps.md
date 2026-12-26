# [M] Add HE-AAC v1 (SBR) and HE-AAC v2 (PS) decoding to kodecs-aac

## Goal

`kodecs-aac` decodes HE-AAC v1 SBR (`mp4a.40.5`, `.05`, explicit and implicit
signaling including GPAC's 1-bit-short explicit config) and HE-AAC v2
Parametric Stereo (`mp4a.40.29`) in proven native Rattle on top of the
graduated 32/64-band QMF filterbanks, verified against ISO/IEC 14496-26 and
FFmpeg 9.0 on native and `wasm32 +simd128` with measured performance for the
SBR/PS stages.

Non-goals: AAC-LC encoding (`aac-lc-encoder.md`); evaluating in `moq-dev/moq`
or publishing to crates.io (`eval.md`).

## Plan

Follow the epic's shared rules for clean-room licensing (ISO/IEC 14496-3,
MIT `oxideav-aac`, Apache-2.0 AOSP `libxaac` only; never FFmpeg, FAAD2, or
Symphonia source), Rattle MIR proof boundaries, and zero-alloc decode.

1. **HE-AAC v1 Spectral Band Replication (SBR)**:
   - Implement SBR header/grid/dtdf/invf/sinusoidal/Huffman envelope and noise
     floor parsing (`FIL` extension payloads) in `#![total]` /
     `#![never_panics]` `.rt` modules with bounded loops and strict error
     handling on hostile payloads.
   - Implement master/derived frequency tables, HF generation (LPC patching and
     chirp filtering), HF adjustment (envelope gain, noise/sinusoidal addition,
     limiting), and connect them to the graduated 32-band analysis and 64-band
     synthesis QMF filterbanks from `aac-lc-decoder.md`.
   - Support both explicit (`mp4a.40.5`, `.05`) and implicit SBR signaling
     (<= 24 kHz core fixed at 2x output rate at `Decoder::new`, matching
     `aac_bits_spike`'s fixed-output contract without synthetic silent AU
     warmup), plus GPAC/MP4Box's 1-bit-short explicit SBR/PS config.
2. **HE-AAC v2 Parametric Stereo (PS)**:
   - Implement PS extension parsing (IID, ICC, IPD/OPD parameters, baseline
     and 34-band modes) and hybrid QMF analysis/synthesis, decorrelator
     all-pass filters, and stereo mixing in proven `.rt` modules on caller-owned
     scratch buffers (zero per-frame heap allocations).
   - Keep stereo output layout fixed from `Decoder::new` whenever PS is
     explicitly signaled or implicitly permitted by a mono config (maintainer
     decision 2026-12-26, matching `rattle2` `aac_bits_spike` and avoiding
     mid-stream shape shifts); fail loudly on invalid or mid-stream shape
     shifts.
3. **Profiling & verification** (fulfilling the spike condition in
   `kixel-ai/rattle2` `bbcd7c6a1`):
   - Measure SBR envelope/HF reconstruction and PS filter runtime and WASM size
     as each stage is written (`swole bench -p kodecs-aac` on native x86-64 /
     ARM64 NEON and `wasm32 +simd128`), confirming stereo HE-AAC v1/v2 stays
     well inside real-time browser budgets.
   - Prove all `.rt` modules via `snek` on x86-64 Linux.
   - Verify ISO/IEC 14496-26 SBR and PS conformance streams and FFmpeg 9.0
     differential checks in `kodecs-aac-harness` (including explicit, implicit,
     and GPAC 1-bit-short configs).
   - Extend `kodecs-aac` fuzz targets to cover hostile SBR/PS `FIL` extensions
     and verify offline `cargo package` and `nix develop --command just ci`.

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Scaffold kodecs-aac, graduate rattle2 AAC kernels, and implement AAC-LC decoder](/quest/m2/kodecs-aac/aac-lc-decoder.md) - provides the crate scaffold, AAC-LC core decoder, and graduated QMF filterbanks

## Related

- [#556](https://github.com/moq-dev/kodecs/issues/556) - part 2 of 4 (closes in `eval.md`)
- [Implement AAC-LC encoder in kodecs-aac](/quest/m2/kodecs-aac/aac-lc-encoder.md) - parallel sibling quest building on `aac-lc-decoder.md`
