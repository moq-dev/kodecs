# [M] Recover High quality at slide changes and refresh H.264 measurements on idle Linux

## Goal

Close the remaining High quality gap at a slide change without regressing
camera motion, screen quality, or rate limits. Refresh `BENCHMARKS.md` on a
controlled idle Linux host.

## Plan

The encoder setup, motion search, reference pricing, variable-rate benchmarks
and AQ evaluation are covered by [#1062](https://github.com/moq-dev/kodecs/pull/1062).
Two items remain.

- Correct the P-picture rate prediction at the first transition in
  `slides-720p`. With one reference, one thread, a single initial IDR and
  `Rate::Variable` at 737,280 bit/s (the second source ladder rung), frame 14
  takes QP 44 and 51,304 bits in High versus QP 14 and 370,632 bits in Main.
  The preceding picture spends 104,008 versus 4,112 bits. Whole-clip PSNR is
  44.60 versus 59.38 dB. AQ leaves these rendered streams byte-identical.
  Disabling the peak allowance drops High to 40.71 dB. The transition
  complexity differs by only 7 in 1.23 million, but High predicts 9,485 bits
  for the prior refinement and learns a coefficient of 1.259 vs Main's 0.237.
  Swapping just that coefficient would select QP 16. Separate how the model
  learns from refinements of a still slide and from new content.
  Preserve the frequent-IDR tests and compare all six sources by PSNR, SSIM
  and VMAF. Keep one-second rate control separate from the one-frame
  `Mode::Live` comparison.
- Run `nix develop --command just bench-report` on idle x86-64 Linux and commit
  the refreshed report. The shared host was busy during #1062. Include
  before/after `just bench origin/main` and `just compression` measurements.

## Hosts

- linux - run the benchmark report and full codec gates
- x86_64 - compare with the published encoder baseline
