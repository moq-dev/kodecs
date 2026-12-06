# [M] Gate kodecs-h264's encoder against its own last run

## Goal

Once `kodecs-h264` encodes and Nightly swole gating is live, fail Nightly when
`kodecs-h264`'s BD-rate (PSNR, SSIM, VMAF) or encoder speed/latency regresses
against its own last accepted run within Nightly's runner budget. Non-goal:
gating x264 or OpenH264 rows or benchmarking before an encoder exists.

## Plan

Follow-up from [#143](https://github.com/moq-dev/kodecs/pull/143) and
[kodecs-h264 root policy](/quest/m1/kodecs-h264/README.md).

- **Compression (BD-rate):** `just compression` is deterministic per build on
  one thread. Store the last accepted BD-rate table for `kodecs-h264` and fail
  Nightly when PSNR, SSIM, or VMAF BD-rate worsens on any source. Swole
  counters were rejected for compression because swole repeats setup in every
  measurement process.
- **Speed and latency in Nightly:** bring `benches/encode.rs` (currently behind
  `kodecs-h264-reference`'s `encode-bench` feature) into Nightly. Add
  `source-*` to the bench job's `inputs-cache.sh` key (which
  [#136](https://github.com/moq-dev/kodecs/pull/136) currently excludes and
  prunes) and bound the row set (for example gating only `kodecs-h264` rows, or
  splitting competitor rows) so the job fits comfortably inside Nightly's
  60-minute budget on a 4-core runner. Use instruction counts (`swole sim`) as
  the speed regression signal alongside swole's corrected timing verdict.

## Required

- [Encode Constrained Baseline I frames](/quest/m2/kodecs-h264/intra.md) - adds kodecs-h264 to the encoder harness lineup
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - Nightly swole regression gate

## Closes

- [#150](https://github.com/moq-dev/kodecs/issues/150)
