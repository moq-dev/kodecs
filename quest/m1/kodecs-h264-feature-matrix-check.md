# [XS] Check kodecs-h264 decoder-only feature combination in just check

## Goal

`just check` compiles and lints `kodecs-h264` with `--all-targets
--no-default-features --features decode` alongside its existing
`--no-default-features` check, so Cargo workspace feature unification cannot
hide decoder code or tests that accidentally depend on `encode`. Non-goals:
changing `kodecs-h264`'s Cargo features or public API.

## Plan

[moq-dev/kodecs#255](https://github.com/moq-dev/kodecs/pull/255) splits
`kodecs-h264` into `decode` and `encode` features and adds
`--no-default-features` to `just check`, which verifies syntax-only builds but
does not catch `decode` code or tests importing `encode` (such as
[moq-dev/kodecs#202](https://github.com/moq-dev/kodecs/pull/202)'s
`crate::encode::tests::Rng` import).

Settled (2026-12-12, `/quest-plan`):

- ✅ Add a `decode`-only `cargo clippy --all-targets` check to `just check`
  once `kodecs-h264`'s feature split lands (rejected: testing only
  `--no-default-features` and `--all-features`).

Implementation:

- Add `cargo clippy -p kodecs-h264 --all-targets --no-default-features
  --features decode --locked -- -D warnings` to `justfile`'s `check` recipe
  next to the `--no-default-features` check (also ensure any `quest.toml`
  clippy task keeps parity if [quest-toml-task-cache](/quest/m1/quest-toml-task-cache.md)
  has landed).
- Verify on a broken variant (temporarily referencing `crate::encode` from a
  `decode` test) that `just check` fails, then confirm `nix develop --command
  just ci` passes.

## Required

- [Move kodecs-h264 test Rng out of encode::tests](/quest/m0/kodecs-h264-shared-test-rng.md) - removes the existing `decode`-to-`encode` test import
- [Decouple kodecs-h265 from H.264 decode and add byte budgets](/quest/m1/kodecs-h265-decouple-and-bounds.md) - introduces the `decode` and `encode` Cargo features on `kodecs-h264`
