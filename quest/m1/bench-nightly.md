# [S] Finish the paired benchmarks every night

## Goal

Nightly times every active workspace benchmark except `encode-bench` against the
previous scheduled tree, and finishes. The job summary lists each `slower` and
`faster` verdict with its ratio and interval, without failing on them. It fails when
a listed benchmark was not timed. Non-goals: self-hosted runners, `swole sim`, and
failing on a verdict, which is [a separate quest](/quest/m2/bench-gate.md).

## Plan

One runner cannot finish: the job has been cancelled at its 60-minute limit on every
scheduled run since 2026-12-15.
[#177](https://github.com/moq-dev/kodecs/pull/177) shards the suite over hosted
runners. Its dispatched run timed 409 of 409 cases in 7 shards, in about 30 minutes
end to end.

Settled (2026-12-06, maintainer on [#177](https://github.com/moq-dev/kodecs/pull/177#issuecomment-7462563180)):

- ✅ Keep every benchmark case and verify that a full paired hosted run fits the job
  budget (rejected: pruning to RTMP first).

Settled (2026-12-12, `/quest-plan`):

- ✅ Keep paired wall-clock `swole bench` on Nightly (rejected: `swole sim`; dropping
  Nightly benchmarks).

Settled (2026-12-21, `/quest-plan` audit):

- ✅ Land #177 now, report-only, on `swole` 0.2.0 (rejected: holding it for the
  `swole` release that fixes false `slower` verdicts).

To finish #177: merge `main`, which has since changed the benchmark job's shell and
the Nightly's cache steps, drop its `## Waiting` item, and dispatch the workflow once
more on the final head.
