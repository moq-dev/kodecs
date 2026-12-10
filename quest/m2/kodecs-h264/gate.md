# [M] Gate kodecs-h264's encoder against its own last run

## Goal

Once Nightly swole gating is live, fail Nightly when
`kodecs-h264`'s BD-rate (PSNR, SSIM, VMAF) or encoder speed/latency regresses
against its own last accepted run within Nightly's runner budget. Gate only
the `kodecs-h264` rows; report x264 and OpenH264 comparisons outside the
tightly budgeted gate (for example in a separate shard/job or via `just compression`).

## Plan

Follow-up from [#143](https://github.com/moq-dev/kodecs/pull/143) and
[kodecs-h264 root policy](/quest/m1/kodecs-h264/README.md). Constrained Baseline
I-frame encoding landed in [#180](https://github.com/moq-dev/kodecs/pull/180);
adding `benches/encode.rs` into Nightly coordinates with
[bench-nightly](/quest/m1/bench-nightly.md) adopting `swole bench --shard`
from merged [kixel-ai/swole#263](https://github.com/kixel-ai/swole/pull/263).

- **Compression (BD-rate):** `just compression` is deterministic per build on
  one thread, and reports BD-rate against the current x264 `medium` anchor
  (which can move when x264 updates or span different quality ranges). Save the
  accepted `kodecs-h264` rate-quality curves directly and compute BD-rate
  between the current and saved `kodecs-h264` curves on matching sources,
  failing Nightly when PSNR, SSIM, or VMAF BD-rate worsens on any source. When
  `metrics::bd_rate` returns `None` (non-overlapping quality ranges), fail the
  gate with a clear report printing both current and saved rate-quality ranges
  so a genuine quality jump is reviewed before updating the saved baseline and
  a large quality drop can never silently pass. Swole counters were rejected
  for compression because swole repeats setup in every measurement process.
- **Speed and latency in Nightly:** bring `benches/encode.rs` (currently behind
  `kodecs-h264-reference`'s `encode-bench` feature) into Nightly. Include
  `source-*` in both the head and baseline fetches (`just fetch-bench` /
  Nightly bench setup) **and** in the bench job's `inputs-cache.sh` key before
  pruning and saving the cache (today [#136](https://github.com/moq-dev/kodecs/pull/136)
  omits `source-*` from both the fetch and the cache key). Select the **last
  accepted** encoder benchmark run as the timing baseline rather than the
  previous scheduled tree, so a failed run never becomes the next night's
  baseline and masks a regression. Preserve that baseline across swole
  upgrades: when the baseline tree's swole harness version differs from `HEAD`
  (`.github/workflows/nightly.yml:139-145`), do not skip the comparison or
  auto-accept a head-only run; compare against the last accepted encoder tree
  with both harnesses built against the same swole version before advancing
  the baseline. Bound the row set (for example gating only `kodecs-h264` rows,
  or splitting competitor rows) so the job fits comfortably inside Nightly's
  60-minute budget on a 4-core runner. Use instruction counts (`swole sim`) as
  the speed regression signal alongside swole's corrected timing verdict.

## Required

- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - Nightly swole regression gate

## Closes

- [#150](https://github.com/moq-dev/kodecs/issues/150)
