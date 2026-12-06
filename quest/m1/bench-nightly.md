# [S] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job fails when swole detects a regression against the
previous scheduled tree. The job summary lists the affected benchmarks and
their head/base timing ratios and intervals.

## Plan

The current swole 0.1.1 pin contains the corrected timing verdict. Finish
verifying the gate on the full paired suite.

## Waiting

- Maintainer: The [December 6 Nightly bench job](https://github.com/moq-dev/kodecs/actions/runs/47671507615/job/146151464007)
  timed out after 40 of 187 benchmarks, before swole wrote the report. Which
  coverage should the gate launch with?
  - Keep full coverage (Recommended) - reduce cold A/A calibration cost and
    verify a full paired hosted run within Nightly's budget before enabling
    the gate.
  - Gate RTMP first - start with the hosted 39-case suite while working on
    timing coverage for the decoder and Opus benchmarks.
