# [S] Fix kodecs-h264 multi-ref uniform deblock flag and LTR frame_num wraparound

## Goal

Fix two multi-reference / long-term reference (LTR) correctness bugs in
`kodecs-h264`'s encoder (introduced in `#938`), enforce short-term `frame_num`
uniqueness in the proven Rattle DPB, and close the multi-ref/LTR fuzzing and
reference-decoder interop gaps so encoder and decoder reconstructions stay
bit-exact across arbitrary LTR sequences and `frame_num` wraparounds.

Non-goals: porting `f64` rate control or motion-search heuristics into `.rt`
(settled in
[rattle-advanced-features](/quest/m2/rattle-advanced-features/README.md));
changing `kodecs-h264` public semver.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix `mbs.uniform` ignoring `ref_idx` and `frame_num` wraparound with LTR
  together with multi-ref/LTR FFmpeg/OpenH264 reference tests in one focused
  encoder quest, separate from decoder OOM/`refresh()` fixes so both land
  cleanly alongside `#951` (rejected: bundling encoder and decoder bugs into
  one quest; merely widening `LOG2_MAX_FRAME_NUM`, which only delays wraparound).

1. **Fix `mbs.uniform` ignoring `ref_idx` (`kodecs-h264/src/encode/macroblock.rs:415`)**:
   - In `Coded::store`, require `self.ref_idx == [self.ref_idx[0]; 4]` (or
     `self.ref_tags == [self.ref_tags[0]; 4]`) alongside `mv == [mv[0]; 4]`
     before setting `mbs.uniform[addr] = true`, matching
     `kodecs-h264/src/deblock_strength.rt:121-123` (`derive`/`alike` only check
     `refs[l][0]` when `uniform` is set).
2. **Fix LTR `frame_num` wraparound and `RefPicList0` ordering (`kodecs-h264/src/encode/mod.rs:536-565, 741-760`)**:
   - Derive `Encoder::order_references` from the staged Rattle `Dpb`'s actual
     list-0 output instead of ignoring `_frame_num`/`_dpb` and sorting by
     `Reverse(tag)` (which diverges from H.264 8.2.4.1 `FrameNumWrap` order
     once `frame_num` wraps past a retained short-term frame).
   - Before `frame_num` wraps onto any retained short-term reference's
     `frame_num` (e.g. after ~16 consecutive `MarkLongTerm` overwrites of an
     existing slot while a short-term frame remains in the DPB), emit
     `Mmco::ForgetShort` for the expiring short-term reference so neither
     sliding-window eviction (`dpb.rt:315-327`) nor MMCO 1 `difference`
     (`encode/mod.rs:556`) fails or violates H.264 7.4.3.
   - Enforce short-term `frame_num` uniqueness in `kodecs-h264/src/dpb.rt` and
     `kodecs-h264/specs/Dpb.antt` (alongside existing long-term `Sole`
     uniqueness).
3. **Close multi-ref/LTR fuzzing and reference-interop gaps**:
   - Extend `kodecs-h264/src/fuzz.rs:256-346` (`fuzz::encode`) to cover
     `max_num_ref_frames > 1`, `encode_control` (`MarkLongTerm`/`Recover`)
     across >16 frames (crossing `frame_num` wraparound), frame dimensions that
     are multiples of 4 and 16 (not just `2 + nibble * 4`), padded strides
     (`stride > width`), and `video_signal`.
   - Add multi-ref and LTR/Recover cross-decoder tests against FFmpeg and
     OpenH264 in `kodecs-h264-reference/tests/encode.rs`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Run before/after `swole` encode speed checks (`just compression speed` /
     `encode-bench`) per `AGENTS.md` to confirm zero speed regression.
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just reference`, and `just rattle-package`.

## Related

- [h264-decoder-oom-policy-and-parser-refresh](/quest/m1/h264-decoder-oom-policy-and-parser-refresh.md) - sibling `kodecs-h264` decoder/parser bug quest
- [h264-decode-and-slides-rc-regressions](/quest/m1/h264-decode-and-slides-rc-regressions.md) - open `kodecs-h264` PR `#951`
