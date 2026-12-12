# [M] Document the kodecs-v4l public API

## Goal

Describe the handwritten Video4Linux 2 API, including stream and buffer
ownership and the safety contract of raw calls. The existing `just check`
catches new undocumented exports through rustdoc.

## Plan

The docs audit found 192 missing-docs warnings outside `src/sys` before the
0.2 trim reduced streaming to mmap capture
([moq-dev/kodecs#60](https://github.com/moq-dev/kodecs/pull/60)). Take a fresh
inventory on Linux using `RUSTDOCFLAGS="--force-warn missing_docs" cargo doc -p
kodecs-v4l --no-deps --all-features --locked` in the Nix dev shell. Enable
`missing_docs` for the handwritten API and keep the lint exception for
generated bindings at the binding module.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Clear the `m1` milestone gate and document the current handwritten API
  directly (rejected: keeping the `m1` gate; gating on `m1` V4L2 quest).

## Hosts

- linux - `kodecs-v4l` is empty off Linux
