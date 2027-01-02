# [S] Refresh H.264 measurements in BENCHMARKS.md on idle Linux

## Goal

Refresh `BENCHMARKS.md` on a controlled idle x86-64 Linux host so the published
encoder throughput and quality baseline reflects the post-[#1062](https://github.com/moq-dev/kodecs/pull/1062),
post-[#1081](https://github.com/moq-dev/kodecs/pull/1081), and post-[#1088](https://github.com/moq-dev/kodecs/pull/1088)
H.264 encoder.

## Plan

The encoder setup, motion search, reference pricing, variable-rate benchmarks,
and AQ evaluation landed in [#1062](https://github.com/moq-dev/kodecs/pull/1062),
the multi-threaded encoder landed in [#1081](https://github.com/moq-dev/kodecs/pull/1081),
and the P-picture rate-model separation for slide changes landed in
[#1088](https://github.com/moq-dev/kodecs/pull/1088). Only the idle-host
benchmark report remains.

- On a genuinely idle x86-64 Linux host (record load average before and after),
  run `nix develop --command just bench-report` and commit the refreshed
  `BENCHMARKS.md`.
- Include before/after `just bench origin/main` and `just compression`
  measurements in the PR validation section.

## Hosts

- linux - run the benchmark report and full codec gates
- x86_64 - compare with the published encoder baseline
