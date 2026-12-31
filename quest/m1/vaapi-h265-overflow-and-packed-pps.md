# [S] Fix kodecs-vaapi H.265 dimension overflow, packed PPS check, and framerate clamp

## Goal

Fix four verified bugs in `kodecs-vaapi`: prevent an arithmetic overflow panic
on large dimensions in H.265 `Stream::with_tools`, verify
`VA_ENC_PACKED_HEADER_PICTURE` before emitting packed PPS headers in H.264
encoding, clamp `framerate.max(1)` in `VAEncMiscParameterFrameRate` when
`Config::framerate == 0`, and check `isize::try_from(segment.size)` in
`MappedCodedBuffer::new`.

Non-goals: rewriting VA-API AV1 OBU writing or changing `kodecs-vaapi` public
semver.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Give `kodecs-vaapi` its own focused `m1` quest independent of PipeWire,
  V4L2, ALSA, and NVENC so hardware FFI fixes land in parallel (rejected:
  bundling five unrelated Linux FFI crates into one quest).

1. **Fix unchecked `next_multiple_of` panic (`kodecs-vaapi/src/encode/h265.rs:198-202`)**:
   - Replace unchecked `config.width.next_multiple_of(round.0)` and
     `config.height.next_multiple_of(round.1)` with `checked_next_multiple_of`
     returning `Error::Limit` (matching `encode.rs:1244`).
2. **Check `VA_ENC_PACKED_HEADER_PICTURE` (`kodecs-vaapi/src/encode.rs:1645-1647`)**:
   - Gate `packed_parameter_sets` (which emits both
     `VAEncPackedHeaderSequence` and `VAEncPackedHeaderPicture`) on both bits
     (or emit each header only when its corresponding driver flag is set).
3. **Clamp unknown framerate (`kodecs-vaapi/src/encode.rs:946-951`)**:
   - Use `self.config.framerate.max(1)` when filling
     `VAEncMiscParameterFrameRate` (matching `hrd_size` at line 1443 and
     `build_sps_pps` at line 1525) instead of sending `0/1` fps.
4. **Check 32-bit `isize::MAX` bound (`kodecs-vaapi/src/buffer.rs:230-231`)**:
   - Validate `isize::try_from(segment.size)` in `MappedCodedBuffer::new`
     (matching `kodecs-vaapi/src/image.rs:116`).
5. **Add mock-driver regression tests and verify**:
   - Add mock-driver unit tests for all four cases (running under Miri).
   - Run `nix develop --command just ci`, `just miri kodecs-vaapi`, and
     `just vaapi` if an Intel/AMD GPU host is available.

## Hosts

- linux - run `just ci` and `just miri kodecs-vaapi` (plus `just vaapi` on an Intel/AMD GPU host if available).
