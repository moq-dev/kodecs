# [S] Add Packed::Bgr and Format::Uyvy SIMD conversions to kodecs-yuv

## Goal

Add `Packed::Bgr` (`from_rgb` / `to_rgb`) and `Format::Uyvy` (`uyvy_to_i420` /
`uyvy_to_nv12` / whole-image conversion) to `kodecs-yuv`'s proven native Rattle
SIMD kernels (`#1069`) so downstream `moq-dev/robots` (ROS 2 `bgr8` and
V4L2/USB/CSI `uyvy` cameras) can drop its intermediate 2.76–6.2 MiB RGB24
byte-swap allocation and scalar 4:2:2 converter in favor of single-pass proven
AVX2/SSE2/NEON/`wasm32 +simd128` conversion.

Non-goals: adding 10-bit pixel formats; relaxing `kodecs-yuv`'s `("", no_more)`
zero-allocation proof; or breaking existing `kodecs-yuv` `0.2.x` semver
(additive enum variants on `#[non_exhaustive]` or semver-checked additions —
verify with `just semver kodecs-yuv`).

## Plan

1. **Add `Packed::Bgr` and `Format::Uyvy` in `kodecs-yuv/src/{color,image}.rt`**:
   - Extend `Packed` with `Bgr` (3-byte `B G R` order) sharing the proven SIMD
     color matrix kernels in `color.rt` with zero intermediate frame allocation.
   - Extend `Format` with `Uyvy` (`U Y0 V Y1` packed 4:2:2) sharing `Yuyv`'s
     deinterleave/repack structure (with the shifted lane shuffle) for both
     `I420` and `Nv12` destinations, keeping `specs/Allows.antt` `("", no_more)`.
2. **Oracle, SIMD/WASM parity, and benchmark coverage**:
   - Add independent scalar oracle tests covering odd widths/strides, edge
     colors, and exact round-trip/reference agreement for `Packed::Bgr` and
     `Format::Uyvy`.
   - Extend `examples/parity.rs` (native, AVX2 vs SSE2, NEON, `wasm32` scalar
     vs `+simd128`), `just miri kodecs-yuv` (64-bit and 32-bit `armv7`), and
     `benches/scale.rs` (reporting GB/s vs memcpy bandwidth).
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-yuv/mir/`
     records.
   - Record ≥5 alternating gated A/B benchmark runs for `Packed::Bgr` and
     `Format::Uyvy` at 1080p/720p (confirming zero regression on existing
     formats) in PR `## Validation`.
   - Run `nix develop --command just ci`, `just miri kodecs-yuv`,
     `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv`.

## Hosts

- linux - run `just rattle-prove`, `just bench`, `just ci`, `just miri kodecs-yuv`, `just semver kodecs-yuv`, and `just rattle-package kodecs-yuv`.

## Closes

- [#1069](https://github.com/moq-dev/kodecs/issues/1069)

## Related

- [yuv-bandwidth-and-q26-simd](/quest/m2/physics-limits/yuv-bandwidth-and-q26-simd.md) - broader `kodecs-yuv` SIMD/bandwidth optimization
- [yuv-scratch-grow-miri-and-packaging](/quest/m1/yuv-scratch-grow-miri-and-packaging.md) - `m1` `Scratch::grow` and Miri fixes
