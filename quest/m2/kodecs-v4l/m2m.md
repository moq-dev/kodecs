# [L] Move moq-video's V4L2 codec layer into kodecs-v4l

## Goal

`kodecs-v4l` drives V4L2 memory-to-memory encoders and decoders through a safe API,
and moq-video keeps no unsafe V4L2 code of its own.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the 2026-12-01
trim of the crate to memory-mapped capture and the closed
[#42](https://github.com/moq-dev/kodecs/issues/42):

- ✅ Move both this and [NVDEC](/quest/m2/kodecs-nvenc-decoder.md) (rejected: NVDEC
  only, which I recommended because nobody has verified this layer on a device;
  neither).

Start from `rs/moq-video/src/v4l2.rs` (1,562 lines). MoQ's encode and decode
backends stay there and call this.

- Reuse the crate's queue ownership and poll timeouts. The buffer arena is
  single-planar and maps memory read-only, so it needs planes and writable mappings
  before either memory-to-memory queue can use it. Extend it rather than adding a
  second one.
- Cover multi-planar formats, the decoder's resolution-change event, drain and stop,
  and controls for bitrate and forced keyframes.
- Keep what moq-video's version already handles: the crop rectangle, a plane's
  `data_offset`, padded planes, and `POLLERR` when a queue has no buffers, which spins
  if taken as readiness.
- Test on `vicodec`, the kernel's virtual codec, beside vivid in `just v4l2`.
  Hosted runners need the module; check that `.github/load-vivid.sh` can load it.
- State in the docs that no device has been verified until MoQ's
  [Raspberry Pi 4 quest](https://github.com/moq-dev/moq/blob/main/quest/parked/v4l2-m2m-device.md)
  runs.

Develop it against moq-video through an untracked patch, then publish, then bump
moq-video, which is a separate change in moq-dev/moq.

## Hosts

- linux

## Related

- [Safe format listing](/quest/m2/kodecs-v4l/formats.md) - the same crate's capture side
