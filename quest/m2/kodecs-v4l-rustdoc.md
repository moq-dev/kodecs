# [M] Document the kodecs-v4l public API

## Goal

Describe the handwritten Video4Linux 2 API, including stream and buffer
ownership and the safety contract of raw calls. The existing `just check`
catches new undocumented exports through rustdoc.

## Plan

The docs audit found 192 missing-docs warnings outside `src/sys` before the
0.2 trim reduced streaming to mmap capture. Take a fresh
inventory on Linux using `RUSTDOCFLAGS="--force-warn missing_docs" cargo doc -p
kodecs-v4l --no-deps --all-features --locked` in the Nix dev shell. Enable
`missing_docs` for the handwritten API and keep the lint exception for
generated bindings at the binding module.
[V4L2 trim](https://github.com/moq-dev/kodecs/pull/60)

## Required

- [m1](/quest/m1/README.md) - document the API after the current cleanup lands
