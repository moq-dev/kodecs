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

`swole` 0.3.0 still gives false verdicts. A [hosted run](https://github.com/moq-dev/kodecs/actions/runs/51308499687)
of identical trees on 2026-12-23 timed all 441 cases and called 3 `slower`, by up
to 16%, and 2 `faster`.

- Before enabling the failure, dispatch the workflow with both trees equal and
  check that no shard reports `slower`. Then inject a slowdown into one benchmark
  and check that the job fails and names it.
- Treat the report's `unresolved` verdict as a warning in the summary, not a
  failure and not a pass.

## Waiting

- kixel-ai/swole: [stop `slower` verdicts on identical trees](https://github.com/kixel-ai/swole/issues/434). Check that a release after 0.3.0 has the fix.
