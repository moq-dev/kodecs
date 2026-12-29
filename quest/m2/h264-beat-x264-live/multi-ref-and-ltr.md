# [M] Add zero-delay multi-reference P-frames and Long-Term Reference (LTR) control to kodecs-h264 encoder

## Goal

Extend `kodecs-h264`'s live encoder beyond single-previous-frame prediction to
support bounded zero-delay multi-reference P-frames (e.g., 2-4 past references
managed via `kodecs-h264`'s already-proven Rattle `Dpb`) and explicit
Long-Term Reference (LTR) marking/recovery controls for real-time streaming
(recovering from packet loss via an acknowledged LTR without costly IDR
bitrate spikes), improving BD-rate on scrolling/occluded/screen content and
live loss resilience with zero added frame delay.

Non-goals: B-frames or future-frame reordering; changing the default 1-ref
fast path latency/memory footprint when multi-ref is not enabled (or making
multi-ref fast enough to default on only if measured speed/BD-rate justifies
it).

## Plan

1. **Multi-reference DPB and MMCO signaling over proven Rattle cores**:
   - Reuse `kodecs-h264/src/dpb.rt` (`Dpb`) for encoder reference management
     (short-term sliding window up to configured `max_num_ref_frames` plus
     explicit MMCO long-term marking/unmarking and `ref_idx_l0` emission in
     `write.rt` / `encode_cavlc.rt` / `encode_cabac.rt`), respecting Table A-1
     level DPB limits (`MaxDpbMbs`).
   - Design a misuse-proof typed encoder config/frame-control API for
     reference count and LTR pinning/acknowledgment (e.g., mark current frame
     as LTR slot, restrict next P-frame to acknowledged LTR slot on loss
     feedback—impossible to reference an unmarked slot).
2. **Fast multi-reference motion estimation**:
   - Extend `kodecs-h264/src/encode/macroblock/inter.rs` and `encode/halves.rs`
     (in `#[forbid(unsafe_code)]` Rust) to cache half-pel planes per active
     reference and search candidate references with early-skip pruning so
     static/screen/repeated-scene macroblocks pick older references cheaply
     while preserving 1..N-thread deterministic byte output.
3. **Verification & measurements**:
   - Follow the clean-room rule in `AGENTS.md`.
   - Prove `.rt` updates (`just rattle-prove`), commit `kodecs-h264/mir/`,
     verify bit-exact decoding across `kodecs-h264::Decoder`, FFmpeg, and
     OpenH264 (`just reference`), add explicit packet-loss LTR recovery tests
     (drop intermediate P-frames, decode subsequent LTR-predicted P-frame
     cleanly without an IDR), record `just compression` BD-rate and speed
     deltas in PR `## Validation`, and run `nix develop --command just ci` and
     `just rattle-package`.

## Hosts

- linux - run `just rattle-prove`, `just reference`, `just compression`, `just ci`, and `just rattle-package`.

## Required

- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - establishes the measured post-Rattle `kodecs-h264` baseline (and transitively waits for the native-Rattle encoder port)

## Related

- [h264-beat-x264-live](/quest/m2/h264-beat-x264-live/README.md)
- [high-profile-8x8dct-and-aq](/quest/m2/h264-beat-x264-live/high-profile-8x8dct-and-aq.md) - parallel sibling quest
