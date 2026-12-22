# [S] Fail Nightly on benchmark regressions

## Goal

Nightly's benchmark report fails when `swole` gives a `slower` verdict against the
previous scheduled tree, and names each affected case with its ratio and
interval. Identical trees never fail it.

## Plan

Decided 2026-12-21 (maintainer, `/quest-plan` audit):

- ✅ Land the sharded, report-only benchmarks first and gate in a separate quest
  (rejected: holding [#177](https://github.com/moq-dev/kodecs/pull/177) until a
  `swole` release fixes false verdicts).

With `swole` 0.2.0, identical trees gave three false `slower` verdicts in one
hosted run. The fix, [kixel-ai/swole#370](https://github.com/kixel-ai/swole/issues/370),
arrives with the release bump.

- Before enabling the failure, dispatch the workflow with both trees equal and
  check that no shard reports `slower`. Then inject a slowdown into one benchmark
  and check that the job fails and names it.
- Treat the report's `unresolved` verdict as a warning in the summary, not a
  failure and not a pass.

## Required

- [Finish the paired benchmarks every night](/quest/m1/bench-nightly.md) - adds the report job this fails
- [Move to the next swole release](/quest/m1/swole-release.md) - fixes false verdicts on identical trees
