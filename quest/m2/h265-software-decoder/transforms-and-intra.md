# [M] Implement proven Rattle HEVC inverse transforms and 35-mode intra prediction

## Goal

Implement HEVC inverse quantization/scaling (8.6.3), inverse transforms
(8.6.4 — 4x4 DST and 4x4/8x8/16x16/32x32 inverse DCT, plus transform-skip
and scaling lists), and all 35 HEVC intra prediction modes (8.4.4.2 — Planar,
DC, Angular 2..34, reference-sample substitution, strong/normal smoothing
filters, and boundary filtering) in proven native Rattle with SIMD + scalar
twins, enabling bit-exact end-to-end I-slice (intra-only, loop-filter-off)
HEVC decoding verified against FFmpeg.

Non-goals: inter motion compensation and MV prediction (parallel sibling
[inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md));
deblocking and SAO filters
([loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)).

## Plan

1. **Proven Rattle HEVC scaling and inverse transforms**:
   - Implement `#![total]` / `#![never_panics]` / `no_more` `.rt` kernels for
     HEVC dequantization (flat + custom `ScalingList` from `scaling.rt`),
     4x4 DST-VII, 4x4/8x8/16x16/32x32 DCT-II inverse transforms (spec
     clip/shift rounding exactness), and `transform_skip` / residual addition.
   - Vectorize transforms with Rattle `std::simd` and test every SIMD path
     (AVX2, SSE2, NEON, `wasm32 +simd128`) bit-for-bit against scalar twins.
2. **Proven Rattle HEVC 35-mode intra sample prediction**:
   - Implement `#![total]` / `#![never_panics]` / `no_more` `.rt` kernels for
     reference-sample availability and substitution (8.4.4.2.2), reference
     smoothing (`strong_intra_smoothing_enabled_flag`, 8.4.4.2.3), Planar, DC
     (with boundary filter), and Angular modes 2..34 (with 1/32-pel
     interpolation and post-filtering for modes 10 and 26) across 4x4 to 32x32
     TBs, consuming the derived luma/chroma intra modes from
     `kodecs_h265::decode` (`rattle/kodecs_h265/src/decode/`).
   - Verify SIMD vs scalar bit-exactness across every mode and block size.
3. **End-to-end intra-only decode verification and scalar-kernel retirement**:
   - Wire transforms + intra prediction onto the coding tree units of
     `decode/syntax.rt` so intra-only HEVC streams (with
     `deblocking_filter_disabled_flag = 1`,
     `sample_adaptive_offset_enabled_flag = 0`) decode bit-exact against FFmpeg
     across all block sizes, scaling lists, PCM, and transform-skip cases.
   - Replace the handwritten scalar Rust intra-prediction, dequantization, and
     inverse-transform functions in `kodecs-h264-reference/src/h265_intra.rs`
     with calls into the new proven Rattle kernels, while keeping its AU
     splitting / FFmpeg picture-pairing harness (`compare`, `Compared`, and
     `tests/h265_intra.rs`) intact so P/B conformance streams (AMP, MERGE, WP)
     still verify intra blocks against FFmpeg until
     [loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)
     retires the harness behind full end-to-end I/P/B decoding (update
     `kodecs-h264-reference/README.md` and `src/lib.rs` comments to match).
4. **Verification**:
   - Follow the clean-room rule in `AGENTS.md`.
   - Run `just rattle-prove` on Linux, commit `mir/` records, check `wasm32`
     with `+simd128`, add kernel fuzzing/differential tests, and run
     `nix develop --command just ci` and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, SIMD/scalar parity, FFmpeg differential checks, `just ci`, and `just rattle-package`.

## Required

- [shared-cabac-allows-and-pps-order](/quest/m2/h265-software-decoder/shared-cabac-allows-and-pps-order.md) - deduplicates the CABAC engine into `rattle/rbsp`, tightens `kodecs-h265` `Allows.antt`, and fixes PPS-before-SPS before transforms and intra build on top

## Related

- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md)
- [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md) - parallel Wave 2 sibling
