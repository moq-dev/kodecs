# [M] Audit test coverage

## Goal

Run the `tests` audit: `quest audit tests` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Measure line coverage once with cargo-llvm-cov from nixpkgs and nixpkgs' LLVM matching
`rustc -vV`'s (`LLVM_COV`, `LLVM_PROFDATA`), over `--workspace --all-targets --all-features`
with a scratch `CARGO_TARGET_DIR`; commit no tooling.

Baseline (2026-11-30, without a GPU or vivid), lines covered:

- kodecs-rtmp 93.4% (5,521 lines)
- kodecs-h264 70.2% (2,553), mostly the cros-codecs-derived parser and writer the
  [relicense](/quest/m1/kodecs-h264/relicense.md) quest retires
- kodecs-nvenc 44.2% (7,915): the driver calls need an NVIDIA GPU, so their tests are ignored
- kodecs-opus 28.1% (27,883): transpiled libopus; the
  [`kodecs-opus-harness`](/kodecs-opus-harness) diffs it against C libopus
- kodecs-v4l 17.2% (1,407): streaming needs vivid, which the Nightly's `just v4l2` loads

Check first: tests the sibling quests landed since (Opus harness and Miri, vivid
mmap and userptr retries, H.264 conformance and differential fuzz, nightly benches),
and whether a GPU host joined the merge queue so the ignored hardware tests run.

## Audit

- tests

## Required

- [m1](/quest/m1/README.md) - the audit runs after m1's work lands

## Scheduled

- 2026-12-07 - earliest start date
