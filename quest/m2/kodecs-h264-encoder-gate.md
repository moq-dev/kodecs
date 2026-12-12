# [M] Gate kodecs-h264's encoder against its own last run

## Goal

Nightly fails when `kodecs-h264`'s encoder speed, latency, or BD-rate (PSNR,
SSIM, VMAF) regresses against its own last accepted run, within Nightly's
runner budget, gating only kodecs-h264's rows and reporting x264 and OpenH264
outside the gate.

## Plan

`drop-h264-encoder` would have closed this issue; the 2026-12-12 decision to
keep the encoder reopens it. The earlier plan (`quest/m2/kodecs-h264/gate.md`
before [#235](https://github.com/moq-dev/kodecs/pull/235)) holds: compare saved
kodecs-h264 rate-quality curves rather than BD-rate against a moving x264
anchor, fail with both ranges printed when the curves don't overlap, fetch
`source-*` in Nightly's bench setup and cache key, take the last accepted run
as the timing baseline, and use `swole sim` instruction counts as the speed
signal.

## Waiting

- Maintainer: the 2026-12-10 scope audit limited Nightly benchmarks to decoder speed and latency, and keeping the encoder for rust2's web types (2026-12-12) did not revisit that. Should Nightly gate the encoder too, or does #150 close as not planned?
  - Close #150 as not planned (Recommended) - Nightly's 60-minute budget is already tight, compression stays on demand via `just compression`, and rust2 needs correctness, not a BD-rate gate
  - Gate the encoder after rate control - catches compression and speed regressions automatically, at Nightly runner time and harness work

## Required

- [Rate control](/quest/m1/kodecs-h264/encoder/rate.md) - the encoder's rate-controlled curves the gate tracks
- [Fail Nightly on verified benchmark regressions](/quest/m1/bench-nightly.md) - Nightly swole regression gate

## Closes

- [#150](https://github.com/moq-dev/kodecs/issues/150)
