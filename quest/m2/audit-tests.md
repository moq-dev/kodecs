# [M] Audit test coverage

## Goal

Run the `tests` audit: `quest audit tests` prints what it checks, what each finding becomes, and how to plan its next run.

## Plan

Measure line coverage once with cargo-llvm-cov from nixpkgs and nixpkgs' LLVM matching
`rustc -vV`'s (`LLVM_COV`, `LLVM_PROFDATA`), over `--workspace --all-targets --all-features`
with a scratch `CARGO_TARGET_DIR`; commit no tooling.

Baseline (2026-11-30, without a GPU or vivid), lines covered:

- kodecs-rtmp 93.4% (5,521 lines)
- kodecs-h264 70.2% (2,553), mostly the cros-codecs-derived parser and writer that
  https://github.com/moq-dev/kodecs/pull/90 since deleted
- kodecs-nvenc 44.2% (7,915): the driver calls need an NVIDIA GPU, so their tests are ignored
- kodecs-opus 28.1% (27,883): c2rust baseline before [moq-dev/kodecs#126](https://github.com/moq-dev/kodecs/pull/126) replaced it with the safe libopus 1.6.1 port; [`kodecs-opus-harness`](/kodecs-opus-harness) diffs it against C libopus
- kodecs-v4l 17.2% (1,407): streaming needs vivid, which the Nightly's `just v4l2` loads

Review the Opus differential harness, vivid mmap restart and timeout recovery,
H.264 conformance and differential fuzzing, and Nightly benchmarks. Check
whether CI now runs Miri for Opus or exercises the ignored hardware tests on a
GPU host. The V4L2 trim removed userptr streaming and its tests
([moq-dev/kodecs#60](https://github.com/moq-dev/kodecs/pull/60)).

Settled (2026-12-10, `/quest-plan` backlog audit):

- ✅ Run by schedule without gating on all of `m1` (rejected: keeping the `m1`
  milestone gate).

## Audit

- tests

## Scheduled

- 2026-12-07 - earliest start date
