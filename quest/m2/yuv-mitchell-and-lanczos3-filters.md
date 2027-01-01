# [S] Add Mitchell and Lanczos3 filters to kodecs-yuv and benchmark 720p-180p quality

## Goal

Add `Filter::Mitchell` (Mitchell-Netravali cubic, `B = 1/3, C = 1/3`) and
`Filter::Lanczos3` (3-lobe windowed sinc) to `kodecs-yuv`'s proven native
Rattle resampler (`kodecs-yuv/src/scale.rt`, `kodecs-yuv/src/resize.rs`) while
keeping `kodecs-yuv` `#![total]`, `#![never_panics]`, `no_more`, zero-unsafe
in `.rt`, running Q14 weight sums within half a unit of the `f64` reference
curves (matching `normalized_weights`), and bit-exact parity across native SIMD
and `wasm32 +simd128`—plus benchmark 720p↔180p/360p ladder VMAF/PSNR and CPU
cost so downstream `moq-video`
([moq-dev/moq#15157](https://github.com/moq-dev/moq/issues/15157)) can drop
`fast_image_resize` and fix its ~8 VMAF 180p bilinear loss using `kodecs-yuv`.

Non-goals: aspect-aware horizontal-vs-vertical pass ordering (queued separately
in
[yuv-aspect-aware-pass-order](/quest/m2/yuv-aspect-aware-pass-order.md)); adding non-8-bit or 10-bit
pixel formats; or migrating `moq-dev/moq` inside this repository.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Extend `kodecs-yuv`'s `#[non_exhaustive] Filter` enum (`Bilinear`,
  `CatmullRom`) with `Filter::Mitchell` and `Filter::Lanczos3` in native Rattle
  so `kodecs-yuv` covers the sharper anti-aliased downscale (`Lanczos3`) and
  ringing-controlled bicubic upscale (`Mitchell`) filters requested in
  `moq-dev/moq#15157` (rejected: leaving `kodecs-yuv` at `Bilinear` +
  `CatmullRom` only).

1. **Extend `kodecs-yuv/src/scale.rt` and `kodecs-yuv/src/resize.rs`**:
   - Replace the `is_cubic: bool` parameter in `window`, `curve`, `weight`,
     `count_taps`, and `weigh` (`kodecs-yuv/src/scale.rt:14-100`) with a Rattle
     filter enum (`Bilinear`, `CatmullRom`, `Mitchell`, `Lanczos3`):
     - `Bilinear`: radius 1 (`reach` factor 2), triangle.
     - `CatmullRom`: radius 2 (`reach` factor 4), Keys' cubic `B=0, C=1/2`.
     - `Mitchell`: radius 2 (`reach` factor 4), Mitchell-Netravali cubic
       `B=1/3, C=1/3`.
     - `Lanczos3`: radius 3 (`reach` factor 6), `sinc(t) * sinc(t / 3)` for
       `|t| < 3` using deterministic Rattle trig/polynomial math (`no_more`,
       no host `libm` escapes, verified so running Q14 weight sums stay within
       half a unit of the `f64` reference curve).
     - **Identity-axis behavior (`src == dst`)**: treat any unscaled axis
       (`src == dst`) as an exact 1-tap identity copy for all four filters
       (including `Mitchell`, matching `scale.rt:20`'s existing `src != dst`
       guard so an unscaled axis never blurs), testing `normalized_weights`
       against the `f64` curve on resized axes (`src != dst`) and exact pixel
       identity on `src == dst`.
   - Expose `Filter::Mitchell` and `Filter::Lanczos3` in
     `kodecs-yuv/src/resize.rs:7-12` (already `#[non_exhaustive]`, semver
     minor).
   - Confirm `MAX_SIDE = 65536` and `Scratch` / `Axis` Q14 tap sums (`sum ==
     16384`) and negative-lobe clamping stay bounded and OOM-safe for radius-3
     filters (including large downscale ratios like 4K -> 180p).
2. **Oracle, parity, and ladder quality/speed measurements**:
   - Extend `kodecs-yuv`'s `f64` reference tests (`kodecs-yuv/src/test.rs`),
     `examples/parity.rs` (`wasm32` scalar vs `+simd128` vs native), and Miri
     coverage to exercise `Mitchell` and `Lanczos3` across upscale, downscale,
     identity, and edge ratios.
   - Add a swole benchmark comparison of `Bilinear`, `CatmullRom`, `Mitchell`,
     and `Lanczos3` at `1280x720 -> 320x180`, `320x180 -> 1280x720`, and
     `1280x720 -> 640x360`, recording before/after speed (`just bench
     origin/main`), `scripts/bench-size.sh` WASM/native delta, and round-trip
     PSNR/VMAF numbers in PR `## Validation`.
3. **Prove and verify**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Run `nix develop --command just ci`, `just semver kodecs-yuv`, and
     `just rattle-package kodecs-yuv`.

## Hosts

- linux - run `just rattle-prove`, `just bench origin/main`, `scripts/bench-size.sh`, `just ci`, `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv`.

## Related

- [moq-dev/moq#15157](https://github.com/moq-dev/moq/issues/15157) - ~8 VMAF 180p loss from bilinear scaling in `moq-video`
- [yuv-aspect-aware-pass-order](/quest/m2/yuv-aspect-aware-pass-order.md) - aspect-aware pass ordering and x86-64/WASM benches
