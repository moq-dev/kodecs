# [M] Audit dependencies

## Goal

Run the `deps` audit: `quest audit deps` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Baseline: 2026-11-30. Compare Cargo releases against the resolved versions in
`Cargo.lock` and check the standalone H.264 and RTMP fuzz manifests separately.
Use GitHub tag SHAs to compare workflow pins. Leave libopus, the NVIDIA Video
Codec SDK, and every forked upstream to
[upstream-sync](/quest/m1/upstream-sync.md). Compare the Rust build pin with moq-dev/moq's for shared
mbx artifacts, and treat the published crates' Rust floor as a separate check.

## Audit

- deps

## Scheduled

- 2026-12-07

## Required

- [Milestone 1](/quest/m1/README.md) - finish the first round of audits and codec work before the next dependency audit
