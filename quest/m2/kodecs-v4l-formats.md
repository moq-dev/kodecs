# [S] List V4L2 formats, sizes, and intervals safely

## Goal

`kodecs-v4l` lists a device's frame sizes and frame intervals through safe
methods beside `enum_formats`, so moq-video's camera capture issues no ioctl of
its own.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the part of the
2026-12-01 trim that left these ioctls to callers: ✅ plan the API gaps found in
SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

The crate already converts `v4l2_frmsizeenum` and `v4l2_frmivalenum`
(`framesize.rs`, `frameinterval.rs`), but tells callers to issue the ioctl
themselves. moq-video does, in unsafe code (`rs/moq-video/src/capture/v4l2.rs`).

Add `enum_framesizes(fourcc)` and `enum_frameintervals(fourcc, width, height)`,
matching how `enum_formats` ends its list and reports errors. Bound the loop, since
a faulty driver may never end it. Once they exist, make the raw conversions
private.

Test against vivid with `just v4l2`, and in Miri with a mock ioctl if the crate's
existing seams allow it.

## Hosts

- linux
