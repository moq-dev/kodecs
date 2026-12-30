# [M] Implement proven Rattle HEVC inter motion compensation, AMVP/merge, and DPB integration

## Goal

Implement HEVC inter prediction in proven native Rattle: 8-tap luma quarter-pel
and 4-tap chroma eighth-pel interpolation kernels (8.5.3.3) with SIMD + scalar
twins, explicit and default weighted bi-prediction, AMVP, merge mode, temporal
motion vector prediction (TMVP / collocated pictures), and reference-picture
management wired onto `kodecs-h265`'s existing proven `Dpb<H>` and
`PocTracker`, enabling bit-exact P- and B-slice decoding (with loop filters
disabled) verified against FFmpeg.

Non-goals: transforms and intra prediction (parallel sibling
[transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md));
deblocking and SAO filters
([loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)).

## Plan

1. **Proven Rattle HEVC 8-tap luma and 4-tap chroma MC + weighted prediction**:
   - Implement `#![total]` / `#![never_panics]` / `no_more` `.rt` kernels for
     HEVC 8-tap separable luma (quarter-pel, keeping 16-bit intermediate
     precision across horizontal->vertical passes per 8.5.3.3.3.2) and 4-tap
     chroma (eighth-pel, 8.5.3.3.3.3), edge clamping, and default + explicit
     uni-/bi-predictive weighting (8.5.3.3.4) across all asymmetric and
     symmetric PU partition shapes (`2Nx2N`, `2NxN`, `Nx2N`, `NxN`, AMP).
   - Vectorize with Rattle `std::simd` and test AVX2, SSE2, NEON, and
     `wasm32 +simd128` bit-for-bit against scalar twins.
2. **Proven Rattle AMVP, merge, and TMVP over existing `Dpb<H>` and `PocTracker`**:
   - Implement spatial merge/AMVP candidate derivation, temporal collocated MV
     scaling (`slice_temporal_mvp_enabled_flag`, POC distance scaling, motion
     vector field compression to 16x16 grid), combined bi-predictive merge
     candidates, zero-MV candidates, and parallel merge regions (`log2_parallel_merge_level`).
   - Integrate slice reference picture lists (`RefPicList0`/`RefPicList1`,
     long-term references, CRA/RASL/RADL handling) directly with
     `kodecs-h265`'s already-proven `dpb.rt` and `poc.rt`—zero duplicate DPB
     logic.
3. **Verification**:
   - Follow the clean-room rule in `AGENTS.md`.
   - Run `just rattle-prove` on Linux, commit `mir/` records, verify bit-exact
     inter-slice decoding (I/P/B, AMP, weighted pred, TMVP, long-term refs,
     open-GOP CRA) against FFmpeg (with loop filters off), check `wasm32
     +simd128`, add MC kernel fuzz/guard-page tests, and run
     `nix develop --command just ci` and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, SIMD/scalar parity, FFmpeg differential checks, `just ci`, and `just rattle-package`.

## Required

- [shared-cabac-allows-and-pps-order](/quest/m2/h265-software-decoder/shared-cabac-allows-and-pps-order.md) - deduplicates the CABAC engine into `rattle/rbsp`, tightens `kodecs-h265` `Allows.antt`, and fixes PPS-before-SPS before inter MC and MVP build on top

## Related

- [h265-software-decoder](/quest/m2/h265-software-decoder/README.md)
- [transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md) - parallel Wave 2 sibling
