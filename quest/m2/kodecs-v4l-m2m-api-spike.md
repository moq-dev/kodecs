# [L] Spike: Add tailored m2m typestates, typed Chroma, and device lookup to kodecs-v4l

## Goal

Implement as a breaking spike and evaluate while and after implementing whether giving `kodecs-v4l::m2m`'s `Encoder` and `Decoder` tailored lifecycle typestates, replacing `Layout { v: Option<Component> }` with a typed `Chroma` enum plus safe plane-copy helpers, pre-sorting `context::enum_devices()`, and adding `m2m::find` eliminates ~215 LOC of ordering boilerplate and manual plane copying in `moq-video` without fighting real V4L2 driver quirks.

Build the full breaking change in a draft PR (no compatibility shims), verify against `moq-video` via an untracked `[patch.crates-io]` override (never committed) plus `just ci` and `just v4l2` (`vivid` + `vicodec`), report the real before/after diff (net LOC delta, bug classes eliminated, and any ergonomic or SoC-quirk friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: changing the camera capture `Stream` API, or adding unverified SoC hardware workarounds before `moq-dev/moq`'s [v4l2-m2m-device](https://github.com/moq-dev/moq/blob/main/quest/parked/v4l2-m2m-device.md) runs.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike and evaluate the real implementation + `moq-video` diff before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Ship tailored `Encoder` vs `Decoder` typestates matching their distinct V4L2 stateful lifecycles alongside typed `Chroma`, safe plane copy, `m2m::find`, and pre-sorted `enum_devices()` — explicitly testing during the spike whether the typestate stays ergonomic against `bcm2835-codec`'s controls-before-`S_FMT` and first-frame-before-`STREAMON` constraints and `moq-dev/moq#12900`'s Jetson requirements (rejected: skipping typestates upfront).

Changes to build and evaluate:

1. **Tailored `Encoder` and `Decoder` lifecycle typestates** (`kodecs-v4l/src/m2m/mod.rs:175-405`):
   - **Encoder**: allow setting controls on `&Device` before configuring; enforce CAPTURE-before-OUTPUT `set_format` (e.g., `set_capture_format` -> `set_output_format` -> `set_crop` / `set_frame_interval`), require queueing the first raw frame (or make `start()` start OUTPUT before CAPTURE once at least one frame is queued, matching `bcm2835-codec`), and tie `drain()`/`resume()` cleanly to the streaming state.
   - **Decoder**: open with OUTPUT format + started OUTPUT queue ready to feed access units; wait for `V4L2_EVENT_SOURCE_CHANGE` to open the CAPTURE queue; require consuming the old `Capture` handle in a `renegotiate(old_capture, ...)` transition on later resolution changes so stale capture buffers cannot outlive `REQBUFS(0)`.
2. **Typed `Chroma` and safe plane-copy helpers** (`kodecs-v4l/src/m2m/layout.rs:12-115`):
   - Replace `Layout { y: Component, u: Component, v: Option<Component> }` with `Layout { pub y: Component, pub chroma: Chroma }` where `Chroma` is `Nv12 { uv: Component } | I420 { u: Component, v: Component }`.
   - Add bounds-checked copy helpers (`copy_from_i420` / `copy_to_i420` or plane iterators/copiers) so `moq-video/src/frame/v4l2.rs:12-105` deletes its manual row-stride offset math and `Option` branching.
3. **Deterministic device discovery** (`kodecs-v4l/src/context.rs`, `kodecs-v4l/src/m2m/mod.rs`):
   - Pre-sort `context::enum_devices()` by device index/path instead of unsorted `read_dir` order.
   - Add `m2m::find` (matching input/output fourcc role, returning matching `(Device, ...)` candidates in deterministic order) so callers stop re-implementing multi-planar M2M node scanning.
4. **Verify & evaluate**:
   - Update `kodecs-v4l` tests and run `nix develop --command just ci` plus `just v4l2` (testing both `vivid` and `vicodec`).
   - Port `moq-video` (`rs/moq-video/src/frame/v4l2.rs`, `decode/backend/v4l2.rs`, `encode/backend/v4l2.rs`, `device/v4l2.rs`) locally via an untracked `[patch.crates-io]` override to verify the real LOC reduction and check whether the `Encoder`/`Decoder` typestates simplify `Phase` enums in `moq-video` or add friction on `bcm2835-codec` / Jetson error-recovery paths.
   - Report in the draft PR: net LOC delta (`kodecs-v4l` + `moq-video`), before/after call-site diffs, bug classes eliminated, and an honest verdict on whether the typestate half earns its complexity alongside `Chroma`/`m2m::find`, then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Hosts

- linux - `just v4l2` needs `vivid` and `vicodec`
