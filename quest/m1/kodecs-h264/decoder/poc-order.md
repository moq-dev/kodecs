# [XS] Refuse pictures output out of POC order

## Goal

Track the last output picture order count (POC) per coded video sequence and
MMCO-5 reset in `kodecs-h264`'s DPB, and return an error when a stream that
violates its declared `max_num_reorder_frames` would output a picture with a
lower POC than one already output, keeping `just fuzz differential` green.
Non-goal: silently dropping out-of-order pictures like FFmpeg.

## Plan

Culprit PR: [#130](https://github.com/moq-dev/kodecs/pull/130) (`Dpb::bump` in
`kodecs-h264/src/decode/refs.rs`).

- Settled (2026-12-06, `/quest-import` of
  [#151](https://github.com/moq-dev/kodecs/issues/151)): ✅ fail loud with an
  error when the DPB would output a picture whose POC is strictly below the
  last output POC since the previous DPB reset (rejected: keeping bumping order
  and ignoring reorder-limit violations in the differential fuzzer).
- Track `last_output_poc: Option<i32>` in `Dpb` (`kodecs-h264/src/decode/refs.rs`).
  Enforce and update `last_output_poc` on **both** output paths: `Dpb::bump`
  and `Dpb::store`'s direct-output path (where a full DPB bumps a reference
  picture retained for prediction and then emits the current non-reference
  picture directly).
- Reset `last_output_poc = None` inside `Dpb::flush` and `Dpb::clear`
  (`refs.rs:1132`), rather than at individual call sites, so IDR
  (`decoder.rs:456, 459`), MMCO 5 (`decoder.rs:597`), and end-of-stream
  `Decoder::flush` (`decoder.rs:277`) all clear it consistently (verify whether
  an MMCO-5 picture itself is output before or after the reset per 8.2.1 /
  C.4.5).
- `Decoder::finish` also bumps once more frames wait than the SPS's
  `max_num_reorder_frames` (or none under POC type 2); that path goes through
  `Dpb::bump`, so the check there covers it.
- Verify any Verus proofs on `Dpb` stay green (`just verify`).
- Add the 208-byte reproducer from
  [#151](https://github.com/moq-dev/kodecs/issues/151) plus a direct-output
  non-reference regression test, and re-run the H.264 conformance suite
  (`just reference`) and `just fuzz differential` to confirm no conformant
  stream trips the check.

## Closes

- [#151](https://github.com/moq-dev/kodecs/issues/151)
