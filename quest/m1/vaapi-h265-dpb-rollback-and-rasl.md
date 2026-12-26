# [S] Roll back H.265 VA-API DPB on failed non-IRAP slices and fix post-EOS RASL flag precedence

## Goal

A rejected non-IRAP H.265 slice in `kodecs-vaapi` leaves the active DPB, ready
queue, sequence state, and bitstream-start flags intact so subsequent valid
pictures keep decoding cleanly; a failed IRAP picture clears the stale pre-IRAP
DPB rather than silently decoding later pictures against prior references; and
the `no_rasl_output_flag` operator-precedence bug in `PictureData::new_from_slice`
matches ITU-T H.265 §8.1.3.

Non-goal: changing the `kodecs-h265` bitstream parser or altering the public
`kodecs-vaapi` decoder API.

## Plan

Verified defects:

1. **DPB destruction on failed non-IRAP H.265 slices**
   (`kodecs-vaapi/src/decode/h265.rs`: `H265::submit`, `H265::begin_picture`,
   `H265::begin_picture_inner`, `H265::derive_rps`,
   `H265::update_dpb_before_decoding`, `H265::decode_slice`,
   `H265::finish_picture`):
   - **State sequence**:
     1. Decode a valid H.265 IDR (POC 0) and trailing reference picture (POC 2)
        into the active DPB.
     2. Feed a malformed non-IRAP P-slice whose RPS omits POC 0 and POC 2 and
        names a missing reference POC 99.
     3. `H265::begin_picture` snapshots `dpb`, `ready`, `sps`,
        `first_picture_*`, `irap_no_rasl_output_flag`, and `prev_tid0_pic`, then
        calls `begin_picture_inner`. Inside `begin_picture_inner`, `derive_rps`
        unmarks POC 0 and POC 2 in `self.dpb` to `Reference::None` and
        `update_dpb_before_decoding` deletes them from `self.dpb` and bumps
        frames into `self.ready`. `begin_picture` returns `Ok(Some(CurrentPicture))`
        and discards the snapshot.
     4. Immediately after, `H265::submit` calls `self.decode_slice(picture, &slice)`,
        which fails (`list0 names a missing H.265 reference picture`). The error
        arm restores only `(first_picture_in_bitstream, first_picture_after_eos) = starts`;
        `self.dpb`, `self.ready`, `self.sps`, `self.irap_no_rasl_output_flag`,
        and `self.prev_tid0_pic` remain mutated.
     5. Likewise, if slice 0 of a non-IRAP picture succeeds and a continuation
        slice fails (`dependent slice segment changes PPS`, sequence change, or
        missing ref) or `finish_picture`'s `run(picture)?` fails, none of the
        DPB/order state is restored.
   - **Observable failure**: The next valid P-picture referencing POC 2 fails
     with a missing reference error because the rejected non-IRAP slice already
     wiped the live DPB.
   - **IRAP constraint**: Rolling back a failed **IRAP** picture (IDR/BLA/CRA)
     after `begin_picture` succeeded would be a regression: restoring the
     pre-IRAP DPB lets trailing pictures meant for the lost IRAP silently decode
     against stale prior references (especially when POC restarts at 0), and
     restoring `irap_no_rasl_output_flag` causes a failed first CRA's RASL
     pictures to error instead of being skipped. After an IRAP fails in
     `decode_slice`, a continuation slice, or `finish_picture`, empty the DPB
     with `self.drain()` (so a failed mid-stream CRA does not discard earlier
     pictures still waiting for output), keep `irap_no_rasl_output_flag` as set
     by the IRAP, and still restore `first_picture_in_bitstream` and
     `first_picture_after_eos` (preserving `H265::submit`'s existing start-flag
     restore so a subsequent CRA after a failed first CRA still starts the
     stream cleanly).

2. **Operator-precedence bug in `no_rasl_output_flag` (spec cleanup)**
   (`kodecs-vaapi/src/codec/h265/picture.rs:89-97`, `PictureData::new_from_slice`):
   - `nalu_type.is_idr() || nalu_type.is_bla() || (nalu_type.is_cra() &&
     first_picture_in_bitstream) || first_picture_after_eos` binds
     `|| first_picture_after_eos` outside `nalu_type.is_cra()`, contradicting
     ITU-T H.265 §8.1.3 and the comment immediately above lines 89-92.
   - Because EOS and `reset()` already drain the DPB, an inter-coded RASL
     picture arriving first after EOS has no references either way; this is a
     one-line spec-conformance cleanup (it only changes behavior for a
     non-conformant all-intra RASL arriving right after EOS without an IRAP).

Implementation steps:

1. Move the H.265 picture transaction snapshot (`dpb`, `ready`, `sps`,
   `replaced_sequence`, `first_picture_in_bitstream`,
   `first_picture_after_eos`, `irap_no_rasl_output_flag`, `prev_tid0_pic`) from
   a local in `H265::begin_picture` onto `CurrentPicture` (or a rollback guard
   held across `H265::submit`):
   - If `begin_picture` itself fails (e.g., `apply_sps` / `Sequence::new`
     error before the picture is admitted), keep restoring the snapshot as
     today.
   - For a **non-IRAP** picture, commit and drop `replaced_sequence` only after
     `H265::finish_picture` succeeds; roll back the snapshot on any error in
     `decode_slice`, multi-slice continuation parsing/PPS mismatch, or
     `finish_picture`.
   - For an **IRAP** picture that fails after `begin_picture` succeeds (in
     `decode_slice`, continuation slice, or `finish_picture`), do **not**
     restore the pre-IRAP DPB or `irap_no_rasl_output_flag`: empty `self.dpb`
     with `self.drain()` (flushing any pre-IRAP pictures still awaiting output
     to `self.ready` rather than discarding them with `clear()`), keep
     `self.irap_no_rasl_output_flag` as set by the IRAP, and still restore
     `(self.first_picture_in_bitstream, self.first_picture_after_eos)` from the
     snapshot so subsequent pictures referencing the lost IRAP fail loudly, RASL
     pictures following a failed first CRA are skipped, and a replacement CRA
     still sees the start-of-stream flags.
2. Parenthesize `PictureData::new_from_slice` (`kodecs-vaapi/src/codec/h265/picture.rs:89-92`)
   as `nalu_type.is_cra() && (first_picture_in_bitstream || first_picture_after_eos)`.
3. Add offline mock/unit tests in `kodecs-vaapi`:
   - Valid IDR + P followed by a bad non-IRAP P-slice naming a missing
     reference (and a second case failing on a continuation slice / `run` error),
     then a valid P referencing the earlier P — verify the DPB survives intact
     and the valid P decodes.
   - Valid IDR(POC 0) followed by a second IDR(POC 0) whose `run()` fails, then
     a trailing P referencing POC 0 — verify the DPB stays empty and the P fails
     loudly rather than silently decoding against the first IDR; plus a failed
     first CRA whose subsequent RASL picture is still skipped via
     `irap_no_rasl_output_flag`.
   - Unit test on `PictureData::new_from_slice` verifying a non-IRAP RASL
     picture with `first_picture_after_eos = true` sets
     `no_rasl_output_flag = false`, while a CRA with
     `first_picture_after_eos = true` sets `no_rasl_output_flag = true`.
4. Verify with `nix develop --command just ci` (and `just vaapi` when running on
   a VA-API host; otherwise note the hardware test gap in the PR).

## Hosts

- linux - `kodecs-vaapi` builds and runs mock tests on Linux

## Related

- [Pipeline kodecs-vaapi encode and decode with reusable staging](/quest/m2/hw-async-pipeline/vaapi.md) - active PR restructures VA-API error types and submission; coordinate or rebase cleanly against it
