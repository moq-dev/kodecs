# [XS] Discard orphan AVC continuation slices on join or loss in kodecs-mpegts

## Goal

Extend `kodecs-mpegts`'s `video::Assembly` continuation-slice reacquisition to `Codec::Avc` (matching `Codec::Hevc`) so joining or recovering after transport packet loss on an H.264 slice with `first_mb_in_slice > 0` discards the orphan slice instead of emitting a corrupt partial access unit and consuming the next intact picture's PES timestamp — strictly non-breaking with zero public API changes.

Non-goals: changing PES PTS ownership for access units that begin with non-VCL NALs (`video.rs` already implements ISO 13818-1 §2.4.3.7's rule that a PES PTS belongs to the first AU commencing in that PES), changing multi-clock PCR silence grading ([Preserve multi-clock silence grace for a lone surviving MPEG-TS clock](/quest/m1/mpegts-surviving-clock-silence.md)), or porting `kodecs-mpegts` to Rattle ([Port kodecs-mpegts demux, mux, clocks, and T-STD scheduler to native Rattle](/quest/m2/rattle-port/kodecs-mpegts.md)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit; revised after Round 1 review):

- ✅ Extend continuation-slice reacquisition (`!self.has_slice` and `boundary == (false, true)`) to `Codec::Avc` in `m1` now and preserve it in the `m2` Rattle port (rejected: changing `self.stamp` to adopt a later PES's PTS at the VCL slice, which would steal PTS from a subsequent AU commencing in that PES when PES packets are not AU-aligned).

Culprit: [moq-dev/kodecs#249](https://github.com/moq-dev/kodecs/pull/249) (`b823462a`, initial `kodecs-mpegts` extraction).

Root cause (`kodecs-mpegts/src/video.rs:150-158, 348-358`):

- `Codec::Avc.boundary()` already inspects `first_mb_in_slice` (`nal[1] & 0x80 == 0`) and returns `(false, true)` for continuation slices, yet line `348` restricts continuation-slice reacquisition (`!self.has_slice`) to `matches!(self.codec, Codec::Hevc)` only. Joining or recovering after TS loss on a multi-slice H.264 continuation slice emits a corrupt partial picture with `Ok(Some(Unit))` and steals the PES PTS intended for the next intact picture.

Changes:

1. **Extend continuation-slice reacquisition to `Codec::Avc` (`kodecs-mpegts/src/video.rs:348-358`)**:
   - Remove the `matches!(self.codec, Codec::Hevc)` guard and check the codec's minimum slice header length (`2` for `Codec::Avc`, `3` for `Codec::Hevc`, matching `video.rs:339-342`) before calling `self.codec.boundary(&self.tail[start..])? == (false, true)` when `!self.has_slice`.
2. **Verification**:
   - Add a unit test in `kodecs-mpegts/src/video/test.rs` mirroring `a_join_mid_hevc_picture_keeps_the_stamp_for_the_first_intact_picture` (`test.rs:373-384`) for `Codec::Avc`: feed an orphan continuation slice with `first_mb_in_slice > 0` (e.g. `[0x41, 0x40, 0xaa]`) followed by an intact IDR (`[0x65, 0x80, 0xbb]`) in a timestamped PES, asserting the orphan slice is discarded and the intact IDR keeps the PES PTS (also cover the split-across-PES case where only 1 header byte has arrived before the second byte).
   - Run `nix develop --command just ci` (including `kodecs-mpegts` fuzz replay tests).

## Related

- [Port kodecs-mpegts demux, mux, clocks, and T-STD scheduler to native Rattle](/quest/m2/rattle-port/kodecs-mpegts.md) - preserve AVC continuation-slice reacquisition in Rattle `video`
