# [XS] Move kodecs-h264 test Rng out of encode::test

## Goal

`kodecs-h264`'s decoder unit tests use a shared `#[cfg(test)]` `Rng` rather than
importing `crate::encode::test::Rng`, so `decode` tests compile independently
of the `encode` module and its test layout. Non-goals: changing public APIs or
Cargo features.

## Plan

Culprit PR: [moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202)
made decoder unit tests import the encoder's test `Rng`. They still do on
`main`: `decode/slice/inter.rs`, `decode/mc/tests.rs`, and
`decode/deblock/test.rs` read `crate::encode::test::Rng`. Test builds compile
today only because `kodecs-h264`'s self dev-dependency enables `internals`,
which enables `encode`, so the coupling hides behind that feature chain.

Settled (2026-12-12, `/quest-plan`):

- ✅ Move `Rng` into shared `kodecs-h264` test support in `m0` now (rejected:
  leaving `Rng` under the encoder's tests).

Implementation:

- Move `Rng` from `kodecs-h264/src/encode/test.rs` into a small shared
  `#[cfg(test)]` module under `kodecs-h264/src/` as `pub(crate) struct Rng`.
- Update the decoder test imports (`decode/slice/inter.rs`,
  `decode/mc/tests.rs`, `decode/deblock/test.rs`) and encoder test imports
  (`encode/transform.rs`, `encode/cavlc/test.rs`, `encode/test.rs`) to use the
  shared `Rng`.
- Verify `nix develop --command just ci` passes.

## Related

- [Check kodecs-h264 decoder-only feature combination in just check](/quest/m1/kodecs-h264-feature-matrix-check.md) - guards against future `decode`-to-`encode` coupling
