# [S] Expose negotiated V4L2 colorimetry and reject odd 4:2:0 crops in kodecs-v4l

## Goal

Expose driver-negotiated V4L2 colorimetry and field order additively on `kodecs-v4l`'s `#[non_exhaustive]` `m2m::Format` and `format::Format` structs, reject odd 4:2:0 crop origins in `m2m::Layout::new`, and fix odd-width 2-plane `NM12` default UV stride — strictly non-breaking with zero behavior change to `Request::color == None`.

Non-goals: changing `Request::color == None`'s documented and tested behavior of preserving the driver's current color fields (`kodecs-v4l/src/m2m/format.rs:21-22`, `kodecs-v4l/src/m2m/test.rs:101-122`), or breaking `kodecs-v4l::m2m` typestate or `Layout` signatures (the `kodecs-v4l-m2m-api-spike` was dropped in [moq-dev/kodecs#562](https://github.com/moq-dev/kodecs/pull/562)).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit; revised after Round 1 review):

- ✅ Expose negotiated V4L2 colorimetry/field additively on `#[non_exhaustive]` `m2m::Format` and `format::Format` and tighten `Layout::new` odd-crop / odd-width `NM12` validation in `m1` now, while keeping `Request::color == None` preserving the queue's existing color fields as documented and tested by `a_format_request_keeps_what_it_leaves_out` (rejected: zeroing color fields on `None`, which would break full-range/JPEG preservation; deferring silent chroma misalignment and missing color readback).

Culprit: [moq-dev/kodecs#520](https://github.com/moq-dev/kodecs/pull/520) (`88d9c31e`) for `m2m/format.rs` and `m2m/layout.rs`; initial single-plane `format/mod.rs`.

Changes:

1. **Expose driver-negotiated colorimetry and field mode (`kodecs-v4l/src/m2m/format.rs:41-54, 206-230`, `kodecs-v4l/src/format/mod.rs:17-30, 55-64`)**:
   - Both `m2m::Format` and `format::Format` are already `#[non_exhaustive]`, yet `Format::from_raw` discards `colorspace`, `ycbcr_enc`, `xfer_func`, `quantization`, and `field` returned by `VIDIOC_G_FMT`/`VIDIOC_S_FMT`. Callers of camera capture (`Device::format`, e.g. full-range MJPEG/BT.601 webcams) and M2M codecs (`Decoder::format`, `Encoder::set_format`, where drivers may silently override `Request::color` or retain earlier colorimetry when `Request::color` is `None`) cannot observe what the driver actually negotiated.
   - Surface the negotiated colorimetry (handling `V4L2_*_DEFAULT = 0` and driver-specific enum values cleanly without failing `from_raw`) and `field` on both `m2m::Format` and `format::Format`, keeping `Request::apply` unchanged so `a_format_request_keeps_what_it_leaves_out` stays green.
2. **Reject odd 4:2:0 crop origins and fix odd-width `NM12` default UV stride (`kodecs-v4l/src/m2m/layout.rs:93-109`)**:
   - In `Layout::new`, reject odd `visible.left` or `visible.top` for 4:2:0 formats with `io::ErrorKind::InvalidInput` / `InvalidData` instead of silently floor-dividing `left / 2` and `top / 2` (which shifts chroma by 1 luma pixel with `Ok(Layout)`).
   - At `layout.rs:96` (`(interleaved: true, contiguous: false)`, i.e. 2-plane `NM12`), compute the fallback UV stride as `stride(1, width.div_ceil(2) * 2)` instead of `stride(1, width)` so odd coded widths do not under-size chroma rows by 1 byte.
3. **Verification**:
   - Add offline unit tests for: `Format::from_raw` preserving negotiated BT.601/BT.709/BT.2020/JPEG/full-range/interlaced/default values; `Layout::new` rejecting odd `visible.left`/`visible.top` and computing even UV fallback stride (`18` for `width = 17`) on 2-plane `NM12`; and confirm `a_format_request_keeps_what_it_leaves_out` stays green.
   - Run `nix develop --command just ci` on Linux (and `just v4l2` on a host with `vivid` and `vicodec`, noting any gap if unavailable).

## Hosts

- linux - V4L2 is Linux-only
