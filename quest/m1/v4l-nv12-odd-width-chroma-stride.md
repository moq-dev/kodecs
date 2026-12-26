# [S] Reject odd contiguous NV12 chroma stride in kodecs-v4l Layout::new

## Goal

`kodecs_v4l::m2m::Layout::new` rejects contiguous single-plane `NV12` formats
whose effective luma stride is odd with `io::ErrorKind::InvalidData`, instead of
returning an interleaved UV `Component` whose stride is smaller than the UV row
width (`width.div_ceil(2) * 2`) and splits the final chroma pair.

Non-goal: changing multi-planar `NM12`, `YU12`, or `YM12` layouts or relaxing
even crop-origin checks.

## Plan

Verified defect:

- **Location**: `kodecs-v4l/src/m2m/layout.rs:103-105` (`Layout::new`):
  ```rust
  let (u, v) = match (interleaved, contiguous) {
      (true, true) => (at(0, chroma_start, left, top / 2, luma)?, None),
  ```
- **State sequence**:
  1. Construct or receive a contiguous single-plane `NV12` `Format` with odd
     `width = 17, height = 2` and `planes = [Plane { stride: 0, size: ... }]`
     (or explicit odd `stride: 17`).
  2. Call `Layout::new(&nv12, Rect::new(17, 2))`.
  3. `luma = stride(0, 17) = 17`, and the `(true, true)` arm passes `luma`
     (`17`) directly as `u.stride`.
- **Observable failure**: Per V4L2's UAPI, contiguous `NV12` shares one
  `bytesperline` between luma and interleaved 2-byte-per-sample UV chroma, so
  `bytesperline` must be even. Accepting an odd `luma` stride yields
  `layout.u.stride = 17`, 1 byte shorter than the 9 UV pairs (`18` bytes) needed
  for a 17-pixel-wide 4:2:0 row; callers reading or writing
  `visible.width.div_ceil(2) * 2` chroma bytes per row overlap the final V
  sample of row `r` with byte 0 of row `r + 1` (and read/write past the end of
  the plane on the last row). Rounding `u.stride` up to `18` would misread
  buffers whose driver actually laid out rows 17 bytes apart, so rejecting odd
  contiguous `NV12` strides as invalid driver data is the only safe fix.

Implementation steps:

1. In `Layout::new` (`kodecs-v4l/src/m2m/layout.rs`), in the `(true, true)` arm
   (contiguous interleaved 4:2:0 `NV12`), check `!luma.is_multiple_of(2)` and
   return `io::Error::new(io::ErrorKind::InvalidData, ...)` before building the
   chroma `Component`.
2. Add unit tests in `kodecs-v4l/src/m2m/layout/test.rs` verifying that
   contiguous `NV12` with odd `width = 17` and `stride = 0` or explicit odd
   `stride = 17` returns `io::ErrorKind::InvalidData`, while odd `width = 17`
   with an explicit even `stride = 18` still succeeds and
   `extreme_numbers_never_overflow` remains green.
3. Verify with `nix develop --command just ci`.

## Hosts

- linux - `kodecs-v4l` builds and runs unit tests on Linux
