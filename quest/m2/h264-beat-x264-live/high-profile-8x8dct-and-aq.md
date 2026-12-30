# [M] Add High-profile 8x8 transform and zero-delay adaptive quantization to kodecs-h264 encoder

## Goal

Add `encode::Profile::High` (`transform_8x8_mode_flag`, proven Rattle forward
8x8 integer transform / quantization / CABAC 8x8 significance emission, and
I8x8 + P-inter 8x8 mode selection) and intra-frame variance-based adaptive
quantization (zero frame delay, per-MB QP delta within each frame) to
`kodecs-h264`, closing the gap to and beating `x264-veryfast` on BD-rate
(PSNR/SSIM/VMAF) on camera, screen, and slide sources while staying fast on
1..N threads.

Non-goals: B-frames, multi-frame lookahead / mb-tree, or custom non-flat
scaling matrices in v1; breaking `Profile::ConstrainedBaseline` or
`Profile::Main` compatibility.

## Plan

1. **Proven Rattle 8x8 forward transform, quantization, and CABAC 8x8 emission**:
   - Add proven `#![total]` / `#![never_panics]` / `no_more` `.rt` forward 8x8
     integer transform and quantization kernels (paired with the already-proven
     `transform_inverse::inverse8x8` in `kodecs-h264/src/transform_inverse.rt`, and `Factors8` in
     `kodecs-h264/src/decode_residual.rt`)
     with SIMD + scalar differential twins.
   - Extend `kodecs-h264/src/encode_cabac.rt` and `write.rt` to emit High
     profile (`profile_idc = 100`, `transform_8x8_mode_flag = 1`,
     `transform_size_8x8_flag`, `significant_coeff_flag` / `last_significant_coeff_flag`
     8x8 contexts, and `mb_qp_delta` cleanly across row-threaded CABAC).
2. **Untrusted Rust 8x8 mode selection and zero-delay variance AQ**:
   - Add `encode::Profile::High` to `kodecs-h264/src/encode/` with clean-room
     8x8 vs 4x4 residual/intra mode selection in `#[forbid(unsafe_code)]` Rust.
   - Implement zero-delay spatial variance AQ (computing per-MB spatial
     activity from the current frame's luma block alone, bounding QP offsets
     for rate-control stability, and keeping per-row determinism intact for
     1..N threads).
   - Keep `Rate::Variable` / `Rate::Constant` bitrate targets and A.3.1 `MinCR`
     level caps honored with AQ enabled.
3. **Verification & measurements**:
   - Follow the clean-room rule in `AGENTS.md`.
   - Prove `.rt` updates (`just rattle-prove`), commit `kodecs-h264/mir/`,
     verify bit-exact decoder parity against `kodecs-h264::Decoder`, FFmpeg,
     and OpenH264 (`just reference`), verify 1..N-thread byte identity, run
     `just compression` (live, live-qp, intra, speed) recording before/after
     BD-rate vs `x264-veryfast` and `x264-medium` in PR `## Validation`, and
     run `nix develop --command just ci` and `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just reference`, `just compression`, `just ci`, and `just rattle-package`.

## Required

- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - establishes the measured post-Rattle `kodecs-h264` baseline (and transitively waits for the native-Rattle encoder port)

## Related

- [h264-beat-x264-live](/quest/m2/h264-beat-x264-live/README.md)
- [multi-ref-and-ltr](/quest/m2/h264-beat-x264-live/multi-ref-and-ltr.md) - parallel sibling quest
