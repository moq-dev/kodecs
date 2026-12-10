# [S] Adopt quest.toml content-addressed task caching

## Goal

`kodecs` declares its `just ci` checks (`check`, `test`, `verify`, workflow/TOML/Nix lints) as granular input-scoped tasks in `quest.toml` run via `quest run`, so unchanged tasks (such as Verus proofs when only non-H.264 crates or docs change, or Rust builds on quest-only edits) skip in milliseconds across local pre-push runs and merge-queue rebuilds.

Non-goals: replacing `cargo test` with `swole test` (owned by [test-swole](/quest/m1/test-swole.md)) or changing the Windows Nightly runner.

## Plan

Coordinate with the cost audit in open PR [moq-dev/kodecs#209](https://github.com/moq-dev/kodecs/pull/209) and [test-swole](/quest/m1/test-swole.md).

Implementation guidance:

- Add `quest.toml` partitioning `just ci` into granular tasks with explicit input globs (for example `quest-check`, `lint-meta` for `actionlint`/`taplo`/`nixfmt`, `fmt-and-sort`, `clippy`, `test`, and `verify` for `kodecs-h264` Verus proofs), ensuring every task's inputs include the lockfiles (`Cargo.lock`, `flake.lock`, `rust-toolchain.toml`, `inputs.txt`) and scripts that can change its result.
- Keep `just ci` delegating to `quest run --tier gate` on Unix (while preserving standalone `just check`, `just test`, `just verify`, and Windows Git Bash compatibility).
- Verify that a second consecutive `just ci` hits the local content-addressed cache on every cacheable task, that a doc/quest-only edit skips Rust compilation and Verus verification, and that editing `kodecs-h264` still re-runs `verify`.

## Related

- [Remove synchronous inline mbx gc from queue-build.yml](/quest/m0/queue-drop-inline-mbx-gc.md) - cuts merge-queue overhead alongside task caching
- [Run tests concurrently with swole test](/quest/m1/test-swole.md) - speeds up uncached Rust test execution
- [Audit build and CI cost](/quest/m2/audit-cost.md) - tracks merge-queue timing
