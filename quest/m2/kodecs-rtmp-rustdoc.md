# [M] Document the kodecs-rtmp public API

## Goal

Describe each public export in kodecs-rtmp, including what events and errors
mean for a session caller. The existing `just check` catches new undocumented
exports through rustdoc.

## Plan

The docs audit found 150 missing-docs warnings on the handwritten API before
the 0.2 trim ([moq-dev/kodecs#83](https://github.com/moq-dev/kodecs/pull/83)).
Take a fresh inventory with `RUSTDOCFLAGS="--force-warn missing_docs"
cargo doc -p kodecs-rtmp --no-deps --all-features --locked` in the Nix dev
shell, then enable `missing_docs` for the current API.

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Clear the `m1` milestone gate and document the current API directly so
  later changes satisfy the lint when they land (rejected: keeping the `m1`
  gate; gating on `m1` RTMP quests).
