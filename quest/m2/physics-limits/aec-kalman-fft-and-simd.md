# [S] Cut kodecs-aec Kalman division/FFT waste, widen FFT to f32x8, and switch to avx2 leaves

## Goal

Drive `kodecs-aec`'s real-time 10 ms echo-cancellation hot path toward its
SIMD ALU ceiling by eliminating 24× redundant `f32x8` vector divisions per
5 ms block (`adapt.rt:111,138`), register-blocking `predict` accumulators
(`adapt.rt:45-90`), widening 128-bit `f32x4` FFT passes and scalar transposes
(`fft.rt:66-92, 144-149`) to 256-bit `f32x8` with SIMD transpose, empirically
testing whether `Path::adapt` (`adapt.rt:105-128`) can stagger its 24×
`constrained(&step)` FFT/IFFT calls without degrading synthetic-room ERLE or
convergence, and switching `kodecs-aec/snek.toml:5` from crate-wide
`avx2 = true` to `avx2 = "leaves"`.

Non-goals: regressing echo-return-loss enhancement (ERLE), double-talk
robustness, or convergence in `kodecs-aec-harness` synthetic room tests;
introducing `unsafe` in `.rt`; or breaking `wasm32 +simd128` parity.

## Plan

1. **Profile baseline cycles per 10 ms frame (`kodecs-aec-harness --bench aec`)**:
   - Use `swole sim` / `swole inspect` on x86-64 Linux to break down time
     across `Path::predict`, `Path::adapt` (divisions vs `constrained` FFTs),
     `Path::follow`, `fft.rt`, `ns.rt`, and `agc2.rt`.
2. **Land 100% quality-preserving SIMD & ALU wins (`kodecs-aec/src/adapt.rt`, `fft.rt`, `snek.toml`)**:
   - Hoist the loop-invariant reciprocal denominators out of `for k in 0..PARTITIONS`
     in both `Path::adapt` (`1.0 / (seen.doubted * 0.5 + noise)`, `adapt.rt:111`)
     and `Path::follow` (`PACE / (seen.plain + QUIET)`, `adapt.rt:138`),
     eliminating 96% of 11–14 cycle `vdivps` instructions.
   - Register-block `main`/`shadow`/`seen` accumulators in `Path::predict`
     (`adapt.rt:82-98`) instead of reloading and storing every partition `k`.
   - Widen `kodecs-aec/src/fft.rt:66-92, 144-149` from `f32x4` (half AVX2
     width) and scalar `.to_array()` transposes/deinterleaves to `f32x8` with
     vectorized SIMD transpose/shuffle.
   - Switch `kodecs-aec/snek.toml:5` from `avx2 = true` to `avx2 = "leaves"`
     with explicit hot DSP roots (`echo::impl-Canceller::cancel`,
     `bank::analyze`, `bank::synthesize`, `ns::impl-Suppressor::suppress`,
     `agc2::impl-Controller::level`), trimming non-SIMD AVX2 duplication.
3. **Empirically evaluate `Path::adapt`'s 24× `constrained(&step)` FFT/IFFT (`adapt.rt:105-128`)**:
   - Today `Path::adapt` runs a full 160-point IFFT + 160-point FFT on **all
     24 partitions** every 5 ms block (192 FFTs / 5 ms = 38,400 FFTs/s for
     stereo render × stereo capture), whereas `Path::follow` (`adapt.rt:145`)
     constrains 1 partition per block.
   - Measure staggered/cyclic constraint schedules (e.g., 1, 2, or 4 partitions
     per block, or peak-energy + round-robin partition) against the full
     `kodecs-aec-harness` synthetic room suite (single-talk ERLE, double-talk,
     echo-path change convergence, non-linear clipping). Keep an algorithmic
     reduction **only** if every quality metric matches or improves; if full
     24-partition constraint is required for fast echo-path convergence, keep
     it and record the measured evidence in PR `## Validation`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aec/mir/`
     records.
   - Record ≥5 alternating gated A/B trials on `kodecs-aec-harness --bench
     aec` (native x86-64/ARM64 and Node `wasm32 +simd128`) plus
     `scripts/bench-size.sh` size deltas in PR `## Validation`.
   - Run `nix develop --command just ci` and `just rattle-package kodecs-aec`.

## Hosts

- linux - run `just rattle-prove`, `swole sim`/`swole bench`, synthetic room tests, `just ci`, and `just rattle-package kodecs-aec`.
- x86_64 - profile AVX2 `f32x8` FFT and `avx2 = "leaves"` speed/size deltas.
