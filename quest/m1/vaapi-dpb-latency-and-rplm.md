# [S] Fix kodecs-vaapi H.265 PicLatencyCount ordering and H.264 ref list modification

## Goal

Fix two silent decoder ordering and reference-list bugs in `kodecs-vaapi` so conforming H.265 B-frame streams never emit frames and timestamps out of order, H.264 `ref_pic_list_modification` never retains ghost duplicate entries or `nonexisting` gap frames, and `H264::reset()` clears stale `reorder_shortfall` across stream resets — non-breaking with zero public API changes.

Non-goals: removing H.264's deliberate in-stream `reorder_shortfall` tolerance for encoders that understate `max_num_reorder_frames` (`kodecs-vaapi/src/codec/h264/dpb.rs:404-413`), or changing missing-reference refusal covered by [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit):

- ✅ Fix H.265 `PicLatencyCount` and H.264 `ref_pic_list_modification` in `m1` now, while keeping H.264's in-stream `reorder_shortfall` encoder-tolerance heuristic intact and only resetting `reorder_shortfall` on `H264::reset()` (rejected: breaking playback of encoders with understated VUI `max_num_reorder_frames` by failing on `reorder_shortfall`; deferring DPB correctness bugs to `m2`).

Culprits: `kodecs-vaapi/src/codec/h265/dpb.rs` (`356ddeab`, vendored from `moq-dev/vaapi`); `kodecs-vaapi/src/decode.rs` `insert_modification` / `short_term_modification` (`9bca281e`, merged in [moq-dev/kodecs#106](https://github.com/moq-dev/kodecs/pull/106)).

Changes:

1. **H.265 `PicLatencyCount` spec conformance (`kodecs-vaapi/src/codec/h265/dpb.rs:195-221`, `kodecs-vaapi/src/decode/h265.rs:1062-1091`)**:
   - `Dpb::store_picture` (`dpb.rs:217-219`) currently increments `pic.pic_latency_cnt += 1` unconditionally for every DPB entry, even when `current.pic_output_flag == false` or when `pic.pic_order_cnt_val < current_poc`. On a conforming Main-profile stream (`max_num_reorder_pics = 2`, `max_latency_increase_plus1 = 1`, `max_dec_pic_buffering_minus1 = 3`, decode-order POCs `[0, 4, 2, 6, 3]`), decoding `6` wrongly increments `4`'s latency to `2` and bumps `4` prematurely, outputting `[0, 2, 4, 3, 6]` with `Ok(...)`.
   - Per ITU-T H.265 C.5.2.3, increment `pic.pic_latency_cnt` only when `current.pic_output_flag` is true and only for existing DPB pictures where `pic.needed_for_output && pic.pic_order_cnt_val > current_poc`.
   - Replace the inverted unit test `the_latency_limit_counts_from_the_reorder_limit` (`decode/h265.rs:1062-1091`) with conforming HEVC DPB ordering tests covering `[0, 4, 2, 6, 3] -> [0, 2, 3, 4, 6]`, a picture truly exceeding `SpsMaxLatencyPictures` (waiting on `>= SpsMaxLatencyPictures` pictures that precede it in output order), and interleaved `pic_output_flag == false` pictures leaving latency unchanged.
2. **H.264 `ref_pic_list_modification` truncation and `nonexisting` refusal (`kodecs-vaapi/src/decode.rs:1098-1104, 1136-1162`)**:
   - In `H264::insert_modification` (`decode.rs:1161`), replace `list.truncate(active)` with `list.truncate(next.min(active))`. When `list.len() < active` (e.g., 2 refs `[A, B]` with `active = 3`, moving `B` to slot 0), skipping the duplicate leaves `next = 2`, so `truncate(3)` currently retains a ghost duplicate `[B, A, B]` that later modifications can shift forward into active slots (compare `kodecs-h264/src/decode/refs.rs:687-705`).
   - In `H264::short_term_modification` (`decode.rs:1098-1104`), refuse `entry.pic.nonexisting` with an error (ITU-T H.264 8.2.5.2; matches `kodecs-h264/src/decode/refs.rs:664`) instead of inserting a `VA_INVALID_ID` gap placeholder into `RefPicList0`/`RefPicList1`.
3. **Reset `reorder_shortfall` on `H264::reset()` (`kodecs-vaapi/src/codec/h264/dpb.rs:58-60`, `kodecs-vaapi/src/decode.rs:728-733`)**:
   - Add a `Dpb::reset_reorder_shortfall(&mut self)` (or `Dpb::reset(&mut self)`) called from `H264::reset()` (`Decoder::flush()`) so an understated-reorder stream does not permanently add latency to unrelated streams decoded later on the same `Decoder`, while keeping `reorder_shortfall` intact across repeated SPSs within one stream.
4. **Verification**:
   - Add offline unit tests for `H264::insert_modification` (`[A, B]` with `active = 3`, multi-mod `[A, B, C]` with `active = 4`), `short_term_modification` rejecting `nonexisting` entries, H.264 RPLM parity against `kodecs-h264`'s Verus-verified `Dpb` on short lists, `reorder_shortfall` resetting across `H264::reset()`, and the H.265 `PicLatencyCount` vectors above.
   - Run `nix develop --command just ci` on Linux (and `just vaapi` where an Intel/AMD GPU is available, confirming all 99 ITU H.264 conformance streams stay green; note any GPU gap in the PR).

## Hosts

- linux - `kodecs-vaapi` compiles and tests on Linux only

## Related

- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - also edits `kodecs-vaapi/src/decode.rs` and `kodecs-vaapi/src/decode/h265.rs`
- [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - sibling VA-API decode pipeline refactor
