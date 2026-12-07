# [M] Document the kodecs-rtmp public API

## Goal

Describe each public export in kodecs-rtmp, including what events and errors
mean for a session caller. The existing `just check` catches new undocumented
exports through rustdoc.

## Plan

The docs audit found 150 missing-docs warnings on the handwritten API before
the 0.2 trim. Take a fresh inventory with `RUSTDOCFLAGS="--force-warn missing_docs"
cargo doc -p kodecs-rtmp --no-deps --all-features --locked` in the Nix dev shell,
then enable `missing_docs` for the current API.
[RTMP trim](https://github.com/moq-dev/kodecs/pull/83)

## Required

- [m1](/quest/m1/README.md) - document the API after the current cleanup lands
