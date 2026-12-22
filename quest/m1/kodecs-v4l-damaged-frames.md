# [S] Skip damaged V4L2 frames

## Goal

`kodecs-v4l` never hands a camera frame the driver flagged as damaged to the caller as
a good one. The stream skips it, waits for the next within the same timeout, and
counts it.

## Plan

`next_frame` (`io/mmap/stream.rs`) returns a buffer flagged `V4L2_BUF_FLAG_ERROR` as
`Ok`, and moq-video encodes it. A USB camera that drops a packet can then show a torn
or half-grey picture. The kernel's `uvcvideo` recently began returning such frames by
default, with [`nodrop=1`](https://www.mail-archive.com/linuxtv-commits@linuxtv.org/msg47126.html),
where it used to drop them.

Decided 2026-12-22 (maintainer, `/quest-plan`): ✅ skip and count them (rejected:
returning them labelled, for the caller to check).

- Requeue the damaged buffer and wait again for what is left of the timeout, so a
  camera that sends only damaged frames times out rather than blocking forever.
- Add a count of damaged frames to the stream. It is additive, so moq-video gets the
  fix from a patch release without the [capture redesign](/quest/m2/kodecs-v4l/capture.md).
- Test it where the flag can be injected: through the crate's mock ioctl if it has a
  seam for it, or vivid's error-injection controls in `just v4l2`.

## Hosts

- linux
