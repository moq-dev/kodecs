# [S] Bound kodecs-yuv scaler dimensions and fix large-downscale filter bugs

## Goal

Prevent multi-gigabyte infallible OOM aborts and severe filter corruption on
large downscale ratios in `kodecs-yuv`: enforce realistic dimension/ratio
bounds with fallible scratch allocation in `resize.rs`, fix the Q14 weight
collapse in `scale.rt::weigh` and per-tap rounding bias in
`scale.rt::sum_rows`, and close `kodecs-yuv`'s accuracy and fuzzing gaps.

Non-goals: adding multi-stage mipmap pyramids unless needed to keep large
downscales accurate within bounded memory; changing RGB/YUV color matrices or
breaking `kodecs-yuv` public semver.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Enforce safe scaler dimension/ratio bounds (with fallible allocation) and
  fix both `scale.rt` filter bugs in `m1` because `validate_size` currently
  accepts up to `1 << 24`, allowing multi-GB OOM aborts and collapsed Q14
  weights (negative spikes / point-sampling pixel 0) on valid API calls
  (rejected: leaving `1 << 24` unbounded; fixing only the precision drift
  without fixing the OOM bound).

1. **Fix `scale.rt` Q14 weight collapse and per-tap rounding bias (`kodecs-yuv/src/scale.rt:85-98, 131-140`)**:
   - In `weigh`, prevent negative weight spikes and collapse onto `table[0] =
     16384` when large tap counts cause all rounded weights to be `0` or their
     sum to overshoot `16384` (spread residual error proportionally or cap max
     taps per pass / reject unsupported ratios cleanly).
   - In `sum_rows`, accumulate `low * fine` before shifting by 8 (or widen the
     accumulator per block) instead of adding `+ 128 >> 8` on every tap,
     eliminating the cumulative ±0.5/tap bias cliff between uniform 127 and
     128.
2. **Tighten dimension/ratio bounds and fallible allocation (`kodecs-yuv/src/resize.rs:26, 62-64, 94-100`)**:
   - Replace the `1 << 24` upper bound in `validate_size` with a safe maximum
     video dimension and/or max downscale tap budget (returning
     `Error::Dimensions` or an OOM error via `try_reserve_exact` rather than
     infallibly allocating multi-GB `Axis` and `band`/`on_side`/`rows` scratch
     buffers, especially on 32-bit/wasm32).
3. **Expand accuracy, weight, and fuzz tests**:
   - Update `kodecs-yuv/src/test.rs:28` (`normalized_weights`) to assert
     Bilinear weights are non-negative and peaked at the center (not just
     `sum == 16384`).
   - Add uniform-127 / uniform-128 and high-ratio downscale tests to
     `kodecs-yuv/tests/accuracy.rs`.
   - Expand `kodecs-yuv/fuzz/` to cover `to_rgb` with `Yuv::I420`, `from_rgb`
     with `Yuv::Nv12`/`Yuv::Yuyv`, `YuvScaler::scale_i420`, and dimensions
     above `255`.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Run before/after `swole` speed checks if a `kodecs-yuv` bench exists (or
     verify no SIMD/scalar/WASM regression) and run `nix develop --command just
     ci` and `just rattle-package kodecs-yuv`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package`.
