# [S] Fail Nightly on verified benchmark regressions

## Goal

The Nightly benchmark job fails when swole detects a regression against the
previous scheduled tree. The job summary lists the affected benchmarks and
their head/base timing ratios and intervals.

## Plan

Keep all benchmarks in the gate. Run the paired suite in parallel on hosted
runners, using the full suite size for swole's timing verdicts. Verify all 187
cases complete within the Nightly job budget with cold timing floors.

## Waiting

- kixel-ai/swole: [Suite-wide significance when sharding paired benchmarks](https://github.com/kixel-ai/swole/issues/255)
  is needed before Nightly can split the suite across hosted runners. The
  [December 6 paired run](https://github.com/moq-dev/kodecs/actions/runs/47671507615/job/146151464007)
  reached 40 of 187 cases within the 60-minute limit.
