# [M] Implement AAC-LC encoder in kodecs-aac

## Goal

`kodecs-aac` encodes AAC-LC in proven native Rattle meeting `moq-audio`'s
requirements (mono, stereo, 3.0, 4.0, 5.0, 5.1, and 7.1 in standard/FFmpeg
channel order; 8–96 kHz sample rates; live `set_bitrate` retuning; 6144 bits/ch
excl. LFE per 1024-sample AU cap; raw AU + `AudioSpecificConfig` output;
1024-sample priming delay) on native and `wasm32 +simd128`, verified by
round-trip decoding against `kodecs-aac` and FFmpeg 9.0.

Non-goals: HE-AAC (SBR/PS) encoding; 6.1 channel layout (must be rejected);
evaluating in `moq-dev/moq` or publishing to crates.io (`eval.md`).

## Plan

Follow the epic's shared rules for clean-room licensing (ISO/IEC 14496-3,
published psychoacoustic papers, and permissive MIT/Apache-2.0 references only;
never FFmpeg, FAAD2, or Symphonia source), Rattle MIR proof boundaries, and
zero-alloc per-frame encoding.

1. **Encoder configuration & validation**:
   - Support standard ISO/IEC 14496-3 sample rates from 8 kHz to 96 kHz and
     channel layouts mono, stereo, 3.0, 4.0, 5.0, 5.1, and 7.1 in
     standard/FFmpeg channel order; reject 6.1, unsupported rates, out-of-range
     bitrates, and non-finite (`NaN`/`inf`) PCM samples loudly.
   - Emit exact `AudioSpecificConfig` bytes matching the configured profile,
     sample rate, and channel layout, with a documented 1024-sample encoder
     priming delay.
   - Support live `set_bitrate` retuning that updates target bit allocation and
     low-pass cutoff / coded bandwidth cleanly mid-stream without reallocating
     or resetting stream framing.
2. **Native Rattle AAC-LC encoding pipeline**:
   - Build on `aac-lc-decoder.md`'s graduated forward 1024- and 128-point MDCT
     and KBD/sine windowing (`aac_dsp_spike`), adding transient/block-switching
     detection (long / start / eight-short / stop windows), M/S stereo decision,
     psychoacoustic masking thresholds and scalefactor-band bit allocation,
     quantization + rate-distortion loop, canonical Huffman codebook selection
     and bitpacking, and bit reservoir management.
   - Enforce ISO/IEC 14496-3's hard `6144 bits/ch` (excluding LFE) per
     1024-sample AU cap by construction (never emitting an oversized AU).
   - Keep per-frame encoding zero-alloc on caller-owned output buffers (planar
     and interleaved `f32` inputs).
3. **Verification**:
   - Prove all `.rt` encoder modules via `snek` on x86-64 Linux.
   - Verify every supported layout (mono through 7.1), sample rate (8–96 kHz),
     live `set_bitrate` sweep, non-finite sample rejection, 6.1 rejection,
     priming delay alignment, and `<= 6144 bits/ch` cap against both
     `kodecs-aac`'s decoder and FFmpeg 9.0 in `kodecs-aac-harness` (including
     spectral/PEAQ-proxy or SNR/LSD quality checks on tonal, speech, and
     transient fixtures so regressions cannot pass silently).
   - Add an encoder fuzz target (`kodecs-aac/fuzz/fuzz_targets/aac_encode.rs`,
     discovered by `.github/fuzz-targets.sh`) with `tests/fuzz.rs` replay.
   - Verify `wasm32 +simd128` build/tests, offline `cargo package`, benchmarks
     via `swole bench -p kodecs-aac`, and `nix develop --command just ci`.

## Hosts

- linux - `just ci`, `kodecs-aac-harness`, and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Scaffold kodecs-aac, graduate rattle2 AAC kernels, and implement AAC-LC decoder](/quest/m2/kodecs-aac/aac-lc-decoder.md) - provides the crate scaffold, `AudioSpecificConfig` types, Huffman tables, and graduated forward MDCT

## Related

- [#556](https://github.com/moq-dev/kodecs/issues/556) - part 3 of 4 (closes in `eval.md`)
- [Add HE-AAC v1 (SBR) and HE-AAC v2 (PS) decoding to kodecs-aac](/quest/m2/kodecs-aac/he-aac-sbr-ps.md) - parallel sibling quest building on `aac-lc-decoder.md`
