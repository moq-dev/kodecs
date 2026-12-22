# [S] List V4L2 formats, sizes, and intervals safely

## Goal

`kodecs-v4l` lists a device's formats, frame sizes, and frame intervals through safe
iterators, so moq-video's camera capture issues no ioctl of its own.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the part of the
2026-12-01 trim that left these ioctls to callers: ✅ plan the API gaps found in
SRT, RTMP, VA-API, V4L2, and NVDEC (rejected: dropping any of the four groups).

The crate already converts `v4l2_frmsizeenum` and `v4l2_frmivalenum`
(`framesize.rs`, `frameinterval.rs`), but tells callers to issue the ioctl
themselves. moq-video does, in unsafe code (`rs/moq-video/src/capture/v4l2.rs`).

Make all three listings lazy iterators of `io::Result`: `formats()`,
`frame_sizes(fourcc)`, and `frame_intervals(fourcc, width, height)`. `enum_formats`
returns a `Vec` today, so moq-video issues that ioctl itself too, to stop at the first
format it can convert (`convertible` in the same file). An iterator covers that and
ends by itself: on the driver's `EINVAL`, after an error, or at a bound, since a faulty
driver may never end its list. Once they exist, make the raw conversions private.

Test against vivid with `just v4l2`, and in Miri with a mock ioctl if the crate's
existing seams allow it. Replacing `enum_formats` breaks the public API, so it lands
with a `!` title.

## Hosts

- linux

## Related

- [Capture stream](/quest/m2/kodecs-v4l/capture.md) - moves the `Capture` trait's methods onto `Device`
