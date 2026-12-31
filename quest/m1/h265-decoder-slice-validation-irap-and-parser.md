# [M] Harden kodecs-h265 multi-slice validation, lost-IRAP handling, and parser shell

## Goal

Close four correctness and fail-loud bugs in `kodecs-h265`'s software decoder
and parser (`#931`): validate subsequent slice segments against the first slice
of a picture, call `Dpb::lose_irap()` on lost IRAPs and reject multi-picture
access units after EOS/EOB, delete the duplicated Rust `Sps::visible_rectangle`
and `max_dpb_size` methods (fixing unchecked multiplication overflow panics),
roll back partial pending-PPS promotions on OOM in `Parser::parse_sps`, and
close the crate's OOM, adversarial-AU fuzzing, and SSE2-vs-AVX2 conformance
gaps.

Non-goals: altering HEVC AMVP candidate derivation (`decode/mvp.rt`, already
verified on 136/136 ITU-T H.265.1 streams including `AMVP_A`/`B`/`C`);
expanding scope beyond progressive 8-bit 4:2:0 Main profile.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix all four verified `kodecs-h265` decoder/parser bugs and add OOM,
  adversarial-AU fuzzing, and SSE2-vs-AVX2 conformance checks in one `m1` quest
  (rejected: speculating on `mvp.rt` AMVP without a failing conformance stream;
  leaving duplicated Rust `Sps::visible_rectangle` alongside the exported
  Rattle function).

1. **Validate subsequent slice segments in a picture (`kodecs-h265/src/decode/decoder.rs:331-376`)**:
   - Record the first slice's `pps_id`, `sps_id`, NAL type, POC, and active
     RPS in `Current`.
   - For every subsequent slice segment (`first_slice_segment_in_pic_flag ==
     false`), reject mismatches in `pic_parameter_set_id`, `sps_id`, NAL type,
     or POC/RPS with a typed parse error instead of feeding a cross-PPS/SPS
     slice into the first slice's `Picture`/`Reconstruction`/`Filter`/`Dpb`
     (matching `kodecs-h264`'s `same_picture` check).
2. **Handle lost IRAPs and single-picture access units (`kodecs-h265/src/decode/decoder.rs:282-328`)**:
   - Call `self.dpb.lose_irap()` whenever an IRAP picture is lost (either
     failing before `self.start()` or failing mid-picture) so stale pre-IRAP
     references are cleared and subsequent RASL pictures are skipped.
   - Reject any slice arriving after `Unit::EndOfSequence` or
     `Unit::EndOfBitstream` within the same `decode_access_unit` call instead
     of silently decoding and storing two pictures under the same `tag`.
3. **Deduplicate `Sps` helpers and fix `parse_sps` OOM rollback (`kodecs-h265/src/parser.rs:268-286, 449-454, 514-519`)**:
   - Replace the duplicated Rust `Sps::visible_rectangle`,
     `SpsMetadata::visible_rectangle`, and `Sps::max_dpb_size` (which panic on
     unchecked `x * window.left` / `x * window.right` overflow) with calls to
     the proven saturating Rattle exports (`kodecs_h265::sps::visible_rectangle`
     and `max_dpb_size`, already exported in `kodecs-h265/snek.toml:42-43`).
   - In `Parser::parse_sps`, stage promoted pending PPSs locally and commit
     them alongside `state.sps[id]` only after all pending PPSs succeed, so an
     OOM on the second pending PPS leaves no orphaned `PpsSlot::Parsed` without
     its SPS.
4. **Close `kodecs-h265` verification gaps**:
   - Add OOM failure-injection tests covering `Decoder` and `Parser`
     (specifically testing `parse_sps` multi-pending-PPS OOM rollback).
   - Extend `kodecs-h265/src/fuzz.rs:315-346` (`decode_api`) to fuzz
     adversarial access-unit boundaries (multi-picture/EOS/cross-PPS slices)
     and assert the tag-accounting invariant (every picture tag is output or
     reported lost once, never both or duplicated).
   - Add a full-decoder SSE2-vs-AVX2 conformance parity test (matching
     `kodecs-h264-harness/tests/sse2.rs`).
5. **Verification**:
   - Run `just rattle-prove` on Linux if any `.rt` changes, run before/after
     `swole` H.265 decode checks if hot paths are touched, and run
     `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just ci`, `just reference`, `just rattle-package`, and `just rattle-prove` if `.rt` changes.
