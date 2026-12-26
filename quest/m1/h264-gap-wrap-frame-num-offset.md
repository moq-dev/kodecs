# [S] Advance FrameNumOffset across wrapping frame_num gaps in kodecs-h264

## Goal

`kodecs_h264::Decoder` derives H.264 §8.2.5.2 `FrameNumOffset` and picture order
counts accurately across `frame_num` gaps that wrap `MaxFrameNum` back to the
previous picture's `frame_num` under picture order count types 1 (`Cycle`) and 2
(`Decode`), matching the ITU-T H.264 reference bit for bit with zero public API
changes.

Non-goal: altering Verus-verified `refs.rs` contracts or changing picture order
count type 0 (`Lsb`), where non-existing frames do not update POC state.

## Plan

Verified defect:

- **Location**: `kodecs-h264/src/decode/decoder.rs`: `Decoder::start`
  (`:1035-1053`) and `Decoder::poc` (`:1093-1105`).
- **State sequence**:
  1. Open a stream with `gaps_in_frame_num_allowed = true`,
     `log2_max_frame_num = 4` (`MaxFrameNum = 16`), and `PicOrderCnt::Decode`
     (type 2) or `PicOrderCnt::Cycle` (type 1).
  2. Decode IDR (`frame_num = 0`, `POC = 0`) and reference frame
     (`frame_num = 1`, `POC = 2`), leaving
     `self.order = { prev_offset: 0, prev_frame_num: 1, prev_ref_frame_num: 1 }`.
  3. Decode a coded picture (e.g. an intra slice or a P-slice predicting from a
     long-term reference) with `header.frame_num = 1` after a full-wrap gap of
     `MaxFrameNum - 1 = 15` missing reference frames (`2..=15, 0`).
  4. `Decoder::start` recognizes `gap == true`, validates the gap via
     `check_gap`, inserts the inferred frames (`0` receives `offset = 16`,
     `POC = 32`), and updates only `self.order.prev_ref_frame_num = 0` without
     advancing `self.order.prev_frame_num` (`1`) or `self.order.prev_offset`
     (`0`).
  5. `Decoder::poc` then evaluates
     `self.order.prev_frame_num (1) > header.frame_num (1)` as `false`, computing
     `offset = 0` and `POC = 2` instead of `offset = 16` and `POC = 34`.
- **Observable failure**: Under type 2, `Dpb::store` rejects the valid picture
  with `Error::Order` (`POC = 2 <= 2`) and commits the stale `prev_offset = 0`,
  causing subsequent frames `2..=15` to compute POCs behind inferred frame `0`
  (`POC = 32`). Under type 1, `POC` jumps backwards by an entire `MaxFrameNum`
  cycle, misordering B-slice reference lists (`Dpb::lists_b` places inferred
  frames into `after` instead of `before`) and failing output order checks.

Implementation steps:

1. In `Decoder::start` (`kodecs-h264/src/decode/decoder.rs:1035-1053`), after
   filling a `frame_num` gap, advance `self.order.prev_frame_num` and
   `self.order.prev_offset` to the last inferred frame
   `last = (header.frame_num + max_frame_num - 1) % max_frame_num` per ITU-T
   H.264 §8.2.5.2:
   - If `last < order.prev_frame_num`, add `i64::from(max_frame_num)` to
     `self.order.prev_offset`.
   - Set `self.order.prev_frame_num = last` alongside
     `self.order.prev_ref_frame_num = last`.
   - Keep type 0 (`PicOrderCnt::Lsb`) `prev_msb` / `prev_lsb` untouched since
     non-existing frames do not invoke type-0 POC derivation.
2. Check that `Decoder::start` also handles a non-reference picture preceding a
   wrapping gap (where `order.prev_frame_num != order.prev_ref_frame_num`) and a
   non-reference picture triggering a wrapping gap without double-counting
   `max_frame_num`.
3. Add unit tests in `kodecs-h264` covering a full-wrap `MaxFrameNum - 1` gap
   (`header.frame_num == prev_ref_frame_num`) under both `PicOrderCnt::Decode`
   and `PicOrderCnt::Cycle`, plus a preceding non-reference picture before a
   wrapping gap, asserting exact monotonic POCs, zero `Error::Order`, and valid
   subsequent P/B reference list ordering.
4. Verify with `nix develop --command just ci`.

## Hosts

- linux - `just ci` runs unit tests and Verus proofs on Linux

## Related

- [Fix H.264 VA-API state rollback, multi-slice boundaries, gap POC wraparound, and MMCO bounds](/quest/m1/vaapi-h264-dpb-rollback-and-conformance.md) - same H.264 §8.2.5.2 gap wraparound defect in the VA-API H.264 decoder
