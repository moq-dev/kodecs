# [M] Proven Rattle H.265 header writer in kodecs-h265 and VA-API migration

## Goal

Implement proven native-Rattle H.265 Main-profile parameter-set (VPS, SPS with
conformance window and VUI, PPS) and slice-header (IDR, P, and generalized-B /
GPB) writers with Annex-B / RBSP emulation-prevention framing in
`rattle/kodecs_h265` (mirroring `kodecs-h264`'s syntax writer), migrate
`kodecs-vaapi/src/encode/h265.rs` onto it, and delete the hand-rolled H.265
bitstream writer in `kodecs-vaapi`.

Non-goals: extracting AV1 OBU writing (`kodecs-vaapi/src/encode/av1.rs` and
the `encode/bits.rs` helpers it uses) out of `kodecs-vaapi`; adding full H.265
software encoding or B-frame/reordering encoder syntax; changing `kodecs-vaapi`'s
public API (handled in
[typed-api-and-shell.md](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md)).

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`): move H.265 header writing into
`kodecs-h265` so hardware encoders (VA-API, and future Vulkan Video / V4L2
stateless) share one proven writer, while keeping AV1 OBU writing local in
`kodecs-vaapi` until a second AV1 encoder exists.

1. **Rattle H.265 bitstream writer (`rattle/kodecs_h265/src/write.rt`)**:
   - Write `#![total]`, `#![never_panics]`, zero-`unsafe` RBSP bit-writing and
     Annex-B NAL framing with `0x00 0x00 0x03` emulation-prevention insertion in
     `rattle/kodecs_h265/src/` (reusing `rattle/rbsp` helpers where helpful).
   - Support writing Main-profile low-latency parameter sets and slice headers
     matching everything `kodecs-vaapi/src/encode/h265.rs` emits:
     - `VPS` (single layer, temporal sub-layer 0)
     - `SPS` (Main profile/tier/level, coded dimensions + right/bottom
       conformance window crop, block/transform hierarchy sizes, coding tool
       flags including `amp`, `sao`, `temporal_mvp`, with
       `num_short_term_ref_pic_sets = 0` and
       `strong_intra_smoothing_enabled_flag = 0` fixed as emitted today, and
       VUI color/range/timing)
     - `PPS` (init QP, `cu_qp_delta`, `transform_skip`, slice-level tool flags,
       with `deblocking_filter_control_present_flag = 0` fixed as emitted
       today)
     - `SliceHeader` (`IDR_W_RADL` I-slice, `TRAIL_R` P-slice, and generalized-B
       / GPB B-slice whose L1 repeats L0 for drivers with
       `VA_PREDICTION_DIRECTION_BI_NOT_EMPTY`, carrying the inline 1-reference
       short-term RPS on P/GPB slices), returning both the Annex-B NAL bytes
       and bit-length metadata needed for VA packed headers.
   - Expose clean typed builders/configs in `rattle/kodecs_h265`'s thin
     `#[forbid(unsafe_code)]` Rust shell (aligned with `kodecs-h264`'s
     `SpsBuilder`/`PpsBuilder`/`SliceHeaderBuilder` style).
   - Prove bounds/termination and add permanent interpreter-vs-translation cases
     in `rattle/kodecs_h265/mir/cases.txt`.

2. **Round-trip and byte-parity tests**:
   - Verify every emitted VPS, SPS, PPS, and slice header parses back cleanly
     through `kodecs_h265::Parser` with matching fields (including
     emulation-prevention escape patterns `00 00 00..=03`).
   - During migration, assert bit-for-bit parity against the existing
     `kodecs-vaapi/src/encode/h265.rs` output across all `Tools` combinations
     (Intel iHD fallback, radeonsi, GPB enabled/disabled, cropped dimensions,
     BT.601/BT.709/full/limited color).

3. **Migrate `kodecs-vaapi/src/encode/h265.rs` and clean up dead code and docs**:
   - Replace the hand-rolled `write_vps`, `write_sps`, `write_pps`,
     `write_slice`, and NAL escaping code in `kodecs-vaapi/src/encode/h265.rs`
     with calls to `kodecs-h265`'s writer.
   - Delete the now-dead `Rbsp::ue` and `Rbsp::se` methods from
     `kodecs-vaapi/src/encode/bits.rs` (and their Exp-Golomb tests from
     `encode/h265.rs`), keeping only the bit-writing helpers `encode/av1.rs`
     uses so `clippy -D warnings` stays clean.
   - Update `kodecs-vaapi/README.md` (Layout section) and module docs in
     `kodecs-vaapi/src/encode.rs` / `encode/h265.rs` so they credit
     `kodecs-h265` for H.265 header writing.

4. **Verify**:
   - Run `just rattle-prove` on Linux and commit updated
     `rattle/kodecs_h265/mir/` records.
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` check on `kodecs-h265`,
     `just miri kodecs-vaapi`, unit tests, and doctests).
   - Run `just vaapi` if the host has an Intel/AMD render node; otherwise note
     the GPU verification gap in the PR.

## Hosts

- linux - `just rattle-prove`, `just miri kodecs-vaapi`, and `just ci` run on Linux

## Required

- [kodecs-h265 API cleanup](/quest/m2/kodecs-h265-api-cleanup.md)

## Related

- [H.265 DPB](/quest/m2/kodecs-vaapi-rewrite/h265-dpb.md)
- [typed API and shell](/quest/m2/kodecs-vaapi-rewrite/typed-api-and-shell.md)
