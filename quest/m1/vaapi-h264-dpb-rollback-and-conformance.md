# [M] Fix H.264 VA-API state rollback, multi-slice boundaries, gap POC wraparound, and MMCO bounds

## Goal

`kodecs-vaapi`'s H.264 decoder preserves its active DPB and sequence state when
an SPS rebuild, non-IDR sequence change, mid-gap overflow, or MMCO list fails
(while leaving the DPB empty after a failed IDR), enforces H.264 §7.4.1.2.4
slice-to-picture boundaries, computes exact H.264 §8.2.5.2 POCs across wrapping
`frame_num` gaps and type-0 gaps, and enforces H.264 §7.4.3.3
`MaxLongTermFrameIdx` bounds on MMCO 3 and 6 without breaking non-IDR joins.

Non-goal: skipping `redundant_pic_cnt > 0` slices (tracked separately in
[#633](https://github.com/moq-dev/kodecs/issues/633)) or changing public APIs.

## Plan

Verified defects:

1. **Destructive `H264::apply_sps` before `Sequence::new`**
   (`kodecs-vaapi/src/decode.rs`: `H264::apply_sps`):
   - **State sequence**: While decoding a valid sequence, feed a mid-stream SPS
     whose coded dimensions exceed hardware `VAConfigAttribMaxPictureWidth` /
     `Height` (or an unsupported VA profile). `H264::apply_sps` calls
     `self.dpb.set_limits(...)`, drains and clears `self.dpb`, and zeroes
     `prev_ref_pic_info`, `prev_pic_info`, and `max_long_term_frame_idx_plus1`
     **before** `Sequence::new(&self.display, format)?`.
   - **Observable failure**: `Sequence::new` returns `Err`, leaving the active
     sequence's DPB and POC/reference state already destroyed.

2. **Partial DPB/order mutations on failed non-IDR pictures and MMCOs**
   (`kodecs-vaapi/src/decode.rs`: `H264::begin_picture`, `H264::decode_slice`,
   `H264::finish_picture`, `H264::handle_frame_num_gap`,
   `H264::handle_memory_management_ops`):
   - **State sequence**:
     - (a) A malformed non-IDR slice carrying a different SPS drains the active
       sequence's DPB in `apply_sps` before failing in `decode_slice` (e.g.,
       `first_mb_in_slice > u16::MAX`, `header_bit_size > u16::MAX`, or missing
       reference).
     - (b) `H264::handle_frame_num_gap` stores non-existing frames into
       `self.dpb` one by one; if a later invented frame fails
       `compute_pic_order_count`, earlier invented frames stay committed without
       updating `prev_ref_pic_info.frame_num`.
     - (c) `H264::handle_memory_management_ops` mutates `self.dpb` and
       `self.max_long_term_frame_idx_plus1` in place across the MMCO loop; if a
       later MMCO fails with `MmcoError`, earlier MMCOs remain applied.
   - **IDR and completed-gap constraints**:
     - Do **not** roll back a failed **IDR** picture after `init_current_pic`
       drains/clears the DPB: if `IDR(0)` #2 fails in `decode_slice` or `run()`,
       restoring `IDR(0)` #1 lets the next `P(frame_num = 1)` silently decode
       garbage against the prior IDR instead of failing loudly (contrast
       `kodecs-h264/src/decode/decoder.rs`: `Decoder::damaged` / `self.lost`).
     - Keep **completed** `frame_num` gap frames when the triggering inter slice
       is subsequently refused for lacking real references, preserving existing
       test `an_h264_inter_slice_on_an_all_nonexisting_dpb_is_refused`
       (`kodecs-vaapi/src/decode/test/bounds.rs:144`).

3. **Orphan and cross-picture slice merging**
   (`kodecs-vaapi/src/decode.rs`: `H264::submit`, `H264::decode_slice`):
   - **State sequence**:
     - (a) Feed an access unit whose first slice has `first_mb_in_slice > 0`:
       `current` is `None`, so `H264::submit` calls `begin_picture` and decodes
       a partial picture with uninitialized leading macroblocks, storing it as a
       valid DPB reference (contrast `kodecs-h264/src/decode/decoder.rs`:
       `Decoder::open`).
     - (b) Feed slice 0 (`first_mb_in_slice == 0`, picture A) followed by a
       slice from picture B with `first_mb_in_slice > 0` and differing
       `frame_num`, `idr_pic_id`, `pic_order_cnt_lsb`, `delta_pic_order_cnt*`,
       `pps_id`, or `nal.ref_idc == 0`. `H264::submit` never checks H.264
       §7.4.1.2.4 picture-identity fields and `H264::decode_slice` silently
       overwrites `current.sps` and `current.pps`.
   - **Observable failure**: Partial pictures poison the reference buffer and
     slices from distinct pictures merge into one VA submission.

4. **`H264::handle_frame_num_gap` wraparound POC corruption and type-0 overflow**
   (`kodecs-vaapi/src/decode.rs`: `H264::handle_frame_num_gap`, `pic_order_count`):
   - **State sequence**:
     - (a) Under POC type 1 or 2 (`gaps_in_frame_num_allowed = true`,
       `MaxFrameNum = 16`, `prev_ref = prev_pic = 14`), feed a coded picture
       with `frame_num = 14` after 15 missing frames (`repeated_reference == true`).
       `handle_frame_num_gap` computes POCs for inferred frames (`12, 13` get
       `frame_num_offset = 16`, `POC = 56, 58`) without updating
       `self.prev_pic_info` (`frame_num = 14`, `frame_num_offset = 0`).
       `init_current_pic` then sees `prev.frame_num (14) > 14 == false`,
       computing `frame_num_offset = 0` and `POC = 28` instead of `60`.
     - (b) Under `PicOrderCnt::Lsb` (type 0), `handle_frame_num_gap` calls
       `compute_pic_order_count` on every non-existing frame with
       `pic_order_cnt_lsb = 0`, contrary to H.264 §8.2.5.2, which can spuriously
       fail with `"picture order count overflows"` when
       `prev_ref.pic_order_cnt_msb` is near `i32::MAX`.
   - **Observable failure**: POC moves backwards past inferred frames, breaking
     B-slice reference list ordering and DPB output order, or valid type-0 gaps
     fail with POC overflow.

5. **Unchecked `long_term_frame_idx` in MMCO 3 and MMCO 6**
   (`kodecs-vaapi/src/codec/h264/dpb.rs`: `Dpb::mmco_op_3`, `Dpb::mmco_op_6`;
   `kodecs-vaapi/src/decode.rs`: `H264::handle_memory_management_ops`):
   - **State sequence**: After an IDR with `long_term_reference_flag = 0` (or
     after MMCO 4 with `max_long_term_frame_idx_plus1 = 0`), feed a slice with
     MMCO 3 (`ShortToLong`) or MMCO 6 (`CurrentToLong`) assigning
     `long_term_frame_idx = 0`.
   - **Observable failure**: Neither `mmco_op_3` nor `mmco_op_6` checks
     `long_term_frame_idx < max_long_term_frame_idx_plus1` (H.264 §7.4.3.3;
     contrast `kodecs-h264/src/decode/refs.rs`: `Dpb::check_long_index`),
     accepting invalid long-term promotions when no long-term frames are
     permitted.
   - **Non-IDR join constraint**: After `H264::new`, `reset()`, or an SPS
     change, `max_long_term_frame_idx_plus1` starts at `0`, and `kodecs-vaapi`
     allows joining a stream at a non-IDR I picture where an earlier MMCO 4
     before the join may have allowed long-term indices. Seed
     `max_long_term_frame_idx_plus1 = u32::from(sps.max_num_ref_frames)` when
     starting/joining at a non-IDR picture, matching
     `kodecs-h264/src/decode/decoder.rs` (`Decoder::start`).

Implementation steps:

1. In `H264::apply_sps`, validate and construct `Sequence::new(&self.display, format)?`
   before calling `self.dpb.set_limits(...)`, draining `self.dpb`, or resetting
   POC/long-term state. Keep a non-IDR rollback path for mid-stream non-IDR SPS
   changes that fail in `decode_slice`/`finish_picture` and for
   `handle_memory_management_ops` failing partway through an MMCO list; do
   **not** roll back a failed IDR (leave its cleared DPB empty so subsequent
   inter slices fail loudly), and keep completed gap frames on inter-slice
   refusal.
2. In `H264::submit`, reject `current.is_none() && first_mb_in_slice != 0`, and
   for continuation slices (`current.is_some() && first_mb_in_slice > 0`) check
   H.264 §7.4.1.2.4 picture identity (`sps`, `pps_id`, `frame_num`,
   `idr_pic_id`, `pic_order_cnt_lsb`, `delta_pic_order_cnt*`, `marking`, and
   `nal.ref_idc == 0`, matching `same_picture` in
   `kodecs-h264/src/decode/decoder.rs`).
3. In `H264::handle_frame_num_gap`, skip `compute_pic_order_count` for
   `PicOrderCnt::Lsb`, pre-validate all inferred frame POCs before mutating
   `self.dpb`, and for types 1 and 2 advance `self.prev_pic_info`
   (`frame_num` and `frame_num_offset`) through every inferred frame (including
   any skipped prefix when `first_invented` fast-forwards across a wrap).
4. Pass `self.max_long_term_frame_idx_plus1` to `Dpb::mmco_op_3` and
   `Dpb::mmco_op_6` (making `mmco_op_6` return `Result<(), MmcoError>`) and
   reject `long_term_frame_idx >= max_long_term_frame_idx_plus1` per H.264
   §7.4.3.3. When decoding starts on a non-IDR picture (after `H264::new`,
   `reset()`, or a new sequence before any IDR), seed
   `self.max_long_term_frame_idx_plus1 = u32::from(sps.max_num_ref_frames)` so
   non-IDR joins on long-term-reference streams keep working.
5. Add offline mock tests in `kodecs-vaapi` covering all 5 defects plus:
   - `IDR(0)` -> failed `IDR(0)` (`run()` error) -> `P(1)` must fail with
     missing reference rather than silently decoding against the first IDR.
   - Verify existing test `an_h264_inter_slice_on_an_all_nonexisting_dpb_is_refused`
     (`kodecs-vaapi/src/decode/test/bounds.rs:144`) remains green unchanged
     (completed gap frames stay in the DPB).
   - Non-IDR I-picture join followed by MMCO 6 (`long_term_frame_idx = 0`)
     succeeds, while MMCO 3/6 after IDR (`long_term_reference_flag = 0`) or
     MMCO 4 (`0`) is rejected.
6. Verify with `nix develop --command just ci` (and `just vaapi` when running on
   a VA-API host; otherwise note the hardware test gap in the PR).

## Hosts

- linux - `kodecs-vaapi` builds and runs mock tests on Linux

## Related

- [Pipeline kodecs-vaapi encode and decode with reusable staging](/quest/m2/hw-async-pipeline/vaapi.md) - active PR modifies `kodecs-vaapi/src/decode.rs`; coordinate or rebase cleanly against it
- [Advance FrameNumOffset across wrapping frame_num gaps in kodecs-h264](/quest/m1/h264-gap-wrap-frame-num-offset.md) - matching H.264 §8.2.5.2 gap wraparound fix in the software decoder
- [#633](https://github.com/moq-dev/kodecs/issues/633) - separate VA-API H.264 `redundant_pic_cnt > 0` skip issue
