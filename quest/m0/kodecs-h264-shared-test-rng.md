# [XS] Move kodecs-h264 test Rng out of encode::tests

## Goal

`kodecs-h264`'s decoder unit tests use a shared `#[cfg(test)]` `Rng` rather than
importing `crate::encode::tests::Rng`, so `decode` tests compile independently
of the `encode` module and its test layout. Non-goals: changing public APIs or
adding Cargo features here (handled by
[kodecs-h265-decouple-and-bounds](/quest/m1/kodecs-h265-decouple-and-bounds.md)).

## Plan

Culprit PR: [moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202)
added `use crate::encode::tests::Rng` to decoder unit tests
(`kodecs-h264/src/decode/slice/inter.rs`, `kodecs-h264/src/decode/mc/tests.rs`,
and `kodecs-h264/src/decode/deblock.rs`). That breaks compilation when combined
with [moq-dev/kodecs#252](https://github.com/moq-dev/kodecs/pull/252) (which
moves encoder tests to `encode::test`) and with
[moq-dev/kodecs#255](https://github.com/moq-dev/kodecs/pull/255) when compiling
`kodecs-h264` with `--no-default-features --features decode`.

Settled (2026-12-12, `/quest-plan`):

- ✅ Move `Rng` into shared `kodecs-h264` test support in `m0` now so both open
  PRs compile cleanly without cross-module coupling (rejected: leaving `Rng`
  under `encode::tests`).

Implementation:

- Move `Rng` from `kodecs-h264/src/encode/mod.rs` (inline `mod tests`) into
  `kodecs-h264/src/lib.rs`'s `#[cfg(test)] mod tests` (or a small shared
  `#[cfg(test)]` helper module) as `pub(crate) struct Rng`.
- Update the decoder test imports (`decode/slice/inter.rs`,
  `decode/mc/tests.rs`, `decode/deblock.rs`) and encoder test imports
  (`encode/transform.rs`, `encode/cavlc.rs`, and encoder tests) to use the
  shared `Rng`.
- Verify `nix develop --command just ci` passes.

## Related

- [Check kodecs-h264 decoder-only feature combination in just check](/quest/m1/kodecs-h264-feature-matrix-check.md) - guards against future `decode`-to-`encode` test coupling once features land
