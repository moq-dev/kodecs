# [S] Hide kodecs-v4l's raw bindings

## Goal

moq-video drives cameras and V4L2 codecs through `kodecs-v4l` with no `unsafe` ioctl of
its own, and the crate's `sys` and `v4l2` modules are private.

## Plan

Decided 2026-12-22 (maintainer, `/quest-plan`): ✅ hide the raw bindings once the safe
API covers MoQ (rejected: keeping them public as an escape hatch).

moq-video has six `unsafe` sites in `capture/v4l2.rs` and 46 in `v4l2.rs`. After the
children land, build it against this crate with an untracked patch, add what it still
needs, then make both modules private along with `Handle::fd` if nothing uses it.
This breaks the public API, so it lands with a `!` title.

## Hosts

- linux
