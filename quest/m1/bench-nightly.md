# [S] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job fails when swole detects a regression against the
previous scheduled tree. The job summary lists the affected benchmarks and
their head/base timing ratios and intervals.

## Waiting

- kixel-ai/swole: Fix [paired timing noise](https://github.com/kixel-ai/swole/blob/main/quest/m1/noise-floors.md)
  and verify it on a GitHub-hosted runner. Compare byte-identical kodecs-rtmp
  benchmark executables to check for false regressions, and check that a known
  slowdown still registers. Record the swole revision and run URL.

## Plan

Update the swole pin to the verified revision and make the Nightly job fail
according to swole's corrected regression verdict. Nightly currently reports
estimated changes for investigation.
