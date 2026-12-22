# [S] Configure the H.264 decoder's output delay and level limit

## Goal

`Decoder::with_config` takes a `#[non_exhaustive]` `Config` with a reorder-depth
hint and a maximum level, and a stream above that level is refused before any
picture is allocated. `Decoder::new` keeps today's defaults with one change that
applies to both: a Baseline stream that states no reorder depth returns each picture
as soon as it is decoded.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ A public `Config` through `Decoder::with_config`, `Decoder::new` keeping the
  defaults, and Baseline returned immediately by both, as OpenH264 does (rejected:
  only fixing Baseline, with no new API).

Why:

- **Delay.** `reorder` in `kodecs-h264/src/decode/decoder.rs` returns `None` when
  the VUI gives no `max_num_reorder_frames`, so pictures wait until the buffer
  fills. The harness's VideoToolbox captures, Baseline and Main without B
  pictures, wait five access units at 720p (167 ms at 30 fps) and four at 1080p.
  Per MoQ's notes, OpenH264 returns Baseline at once and holds Main for one frame.
- **Memory.** Level 6.2 allows large pictures, and a caller that only expects
  1080p has no way to say so. The level bounds picture size and reference count
  together.

Details:

- The hint overrides a missing VUI value only. A stream that states its reorder
  depth keeps it. Document that a hint below the true depth returns pictures out
  of order.
- Zero reordering for Baseline applies to `profile_idc` 66, and to Extended
  streams that keep to Constrained Baseline, only when the VUI gives no
  `max_num_reorder_frames`. Baseline has no B slices, but picture order count type
  0 still lets a stream send P pictures out of output order. The conformance
  `order.txt` must keep passing for every in-scope stream. If one breaks, keep
  today's wait and let only the hint remove it.
- Refuse a level above the maximum with its own error, from the SPS, before
  allocating.
- moq-video already carries `reorder: Option<u8>` from the catalog in
  `rs/moq-video/src/decode/backend/mod.rs`, but its kodecs backend has nowhere to
  pass it.

## Related

- [Loss recovery](/quest/m1/kodecs-h264/decoder/recovery.md) - edits the same decoder state
