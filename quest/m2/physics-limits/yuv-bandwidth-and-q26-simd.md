# [M] Push kodecs-yuv scaling and color conversion to memory-bandwidth limits and vectorize Q26

## Goal

Eliminate `kodecs-yuv`'s Q14→Q26 **100% scalar fallback cliff**
(`kodecs-yuv/src/resize.rt:121-248`, closing
[#1033](https://github.com/moq-dev/kodecs/issues/1033) and preventing steep
radius-3 `Lanczos3` downscales like `4K -> 180p` and `720p -> 16x10` from
dropping 16×–32× to scalar `i64` loops), remove the double full-band 16×16
transpose and redundant `scratch.rows` memcpy in `Order::Bands`, support
aspect-aware horizontal-vs-vertical SIMD pass ordering, tighten RGB↔YUV SIMD
arithmetic, switch `kodecs-yuv/snek.toml` from `avx2 = true` to
`avx2 = "leaves"`, and expand `kodecs-yuv/benches/scale.rs` to 1080p/4K,
RGB24/YUYV/I420, and thumbnail reductions reporting GB/s vs measured DRAM/L2
memcpy bandwidth.

Non-goals: relaxing the 1-level `f64` accuracy bound on adversarial inputs or
extreme ratios (`65536x1 <-> 1x65536`); introducing `unsafe` in `.rt`; or
adding 10-bit pixel formats.

## Plan

1. **Expand benchmarks & compute DRAM/L2 bandwidth ceilings (`kodecs-yuv/benches/scale.rs`)**:
   - Add 1080p/4K NV12/I420/RGBA/RGB24/YUYV conversion & scaling cases, plus
     steep thumbnail reductions (`1280x720 -> 16x10`, `3840x2160 -> 320x180`)
     for `Bilinear`, `CatmullRom`, `Mitchell`, and `Lanczos3`.
   - Record raw bytes read+written per frame and theoretical L2/DRAM memcpy
     floor (e.g., 4K RGBA→NV12 = 45.4 MB ≈ `0.45 ms` at 100 GB/s DRAM) so every
     optimization is measured in GB/s against physics.
2. **Vectorize wide Q26 long-filter reductions (`#1033`, `kodecs-yuv/src/resize.rt:121-248`, `scale.rt`)**:
   - Today `Plan::new` drops to `Passes::Lines` (100% scalar, single-channel
     `i64` MAC) whenever `gain * (255 * error + (1 << 20)) >= 2 << 26` —
     causing `1280x720 -> 16x10` to regress `1.322 -> 1.652 ms` (bilinear) /
     `2.775 -> 3.462 ms` (Catmull-Rom) on x86-64 and `2.30 -> 4.11 ms` /
     `3.28 -> 6.76 ms` on `wasm32 +simd128` (`#1033`).
   - Implement vectorized SIMD Q26 (or chunked `i32x8` / widening `i64x4`
     accumulators) in `kodecs-yuv`'s native Rattle core for long windows so
     thumbnail reductions and radius-3 `Lanczos3` downscales run at full SIMD
     width while preserving the exact 1-level `f64` accuracy bound, flat-field
     invariance, bounded scratch, and `65536x1 <-> 1x65536` cheap path.
3. **Eliminate double 16×16 transpose, redundant band memcpy, and fixed pass order (`resize.rt:198-206`, `scale.rt:163-335`)**:
   - In `Order::Bands`, write filtered rows directly to `dst.data` (or fuse
     into a single pass/transpose) instead of `vertical -> band -> transpose16
     -> on_side -> sum_columns -> transpose16 -> scratch.rows -> copy_part ->
     dst.data`.
   - Allow horizontal-first SIMD band execution when `dst.width * src.height <
     src.width * dst.height` (aspect-aware pass ordering) so wide downscales
     do not filter discarded horizontal pixels in the vertical pass.
   - Simplify `sum_rows` (currently 14 `u16x16` ops per tap for 32 pixels) and
     `color.rt:157-215` `mix()` (currently 18 vector multiplies per 32 pixels
     + 4-stage `interleave` unscramble), adopting `dot_pairs`/`widening_mul`
     once [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728)
     lands and filing any newly exposed `mir2rs` gap upstream.
4. **Switch `kodecs-yuv/snek.toml:7` to `avx2 = "leaves"` + explicit kernel roots**:
   - Keep setup/planning exports (`count_taps`, `weigh`, `new`, `copy`,
     `orders`) single-copy while dispatching AVX2 once per `from_rgb`,
     `to_rgb`, `repack`, and `scale` call.
5. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Verify 1-level `f64` accuracy across all filters, extreme ratios, and
     `wasm32` scalar vs `+simd128` vs native parity.
   - Record ≥5 alternating gated A/B trials on x86-64, ARM64, and Node
     `wasm32 +simd128` (including both `#1033` `scale[10]` cases, 360p/1080p/
     4K cases, and GB/s vs memcpy bandwidth) plus `scripts/bench-size.sh`
     native/WASM sizes in PR `## Validation`.
   - Run `nix develop --command just ci` and `just rattle-package kodecs-yuv`.

## Hosts

- linux - run `just rattle-prove`, x86-64/ARM64/Node `wasm32 +simd128` benchmarks, `just ci`, and `just rattle-package kodecs-yuv`.
- x86_64 - verify AVX2 GB/s throughput and `#1033` thumbnail speedup.

## Closes

- [#1033](https://github.com/moq-dev/kodecs/issues/1033)

## Related

- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` `dot_pairs` (`pmaddwd`/`pmaddubsw`) and `noalias`/`inbounds`
