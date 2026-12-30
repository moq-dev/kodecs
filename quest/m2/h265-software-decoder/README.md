# Build clean-room native-Rattle software H.265 (HEVC) decoder in kodecs-h265

## Goal

Build a clean-room, native-Rattle, bit-exact progressive 8-bit 4:2:0 Main
profile HEVC software decoder inside `kodecs-h265` behind an opt-in `decode`
feature (keeping `--no-default-features` syntax/DPB-only), directly on top of
`kodecs-h265`'s already-proven Rattle bitstream parser, `PocTracker`, and
`Dpb<H>`, eliminating FFmpeg / WebCodecs HEVC software fallback gaps across
native Rust and kilobyte-scale `wasm32 +simd128`.

Non-goals: Main 10 (10-bit), 4:2:2 / 4:4:4, interlaced, or Range/Screen
Content Extensions in v1 (reject unsupported profiles/bit depths/tools loudly
with typed `Error::Unsupported`, never silently guess); software H.265
encoding in this epic (separate future epic once the decoder and its shared
kernels are proven and benchmarked).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` VISION/AGENTS audit) and refined
2026-12-30 (maintainer, `/quest-plan` 24h audit):

- ✅ Build a clean-room native-Rattle software H.265 Main-profile decoder in
  `kodecs-h265` across right-sized `[M]` children (on the landed CABAC and CTU
  syntax, prerequisite `shared-cabac-allows-and-pps-order`, then parallel
  `transforms-and-intra` and `inter-mc-and-mvp`, then
  `loop-filters-and-conformance`), reusing `kodecs-h265`'s existing proven
  parser, `PocTracker`, and `Dpb<H>` (rejected: leaving `kodecs-h265`
  permanently parser-only and relying on C/FFmpeg for software HEVC decode).
- ✅ Sequence
  [shared-cabac-allows-and-pps-order](/quest/m2/h265-software-decoder/shared-cabac-allows-and-pps-order.md)
  ahead of `transforms-and-intra` and `inter-mc-and-mvp` to deduplicate the
  CABAC engine into `rattle/rbsp` (`#877`), move `kodecs-h265`'s `Allows.antt`
  off crate-root infallible `allocations`, and support PPS-before-SPS (`#878`)
  before more decoder modules build on top (rejected: deferring CABAC
  deduplication as a parallel follow-up).

Shared rules for every child quest:

- **Strict clean room (`AGENTS.md`)**: work strictly from the ITU-T H.265
  specification, papers, and permissively licensed BSD/MIT/Apache references;
  **never** read FFmpeg, x265, libde265, or any other copyleft codec source
  while writing code (differential testing and benchmarking against FFmpeg is
  fine).
- **Proven Rattle core, zero handwritten `unsafe`**: write all CABAC, CTU
  syntax, transforms, intra prediction, motion compensation, MVP/merge,
  deblocking, and SAO cores in `#![total]` / `#![never_panics]` `.rt` modules
  with `specs/Allows.antt` (`no_more` on per-block/pixel hot kernels,
  `fallible_allocations` on picture/state allocation) and zero `unsafe` in
  `.rt`. Keep the thin Rust shell under `#![deny(unsafe_code)]` /
  `#[forbid(unsafe_code)]` and preserve `RefUnwindSafe`.
- **SIMD + scalar parity & offline packaging**: test every SIMD kernel (AVX2,
  SSE2, NEON, `wasm32 +simd128`) bit-for-bit against a scalar twin, verify
  `wasm32-unknown-unknown` with `+simd128`, keep `kodecs-h265` syntax-only
  under `--no-default-features`, and verify offline `just rattle-package`
  without `snek` on `PATH`.
- **Bit-exact and fail loud**: decoded YUV420 output must match FFmpeg /
  ITU-T H.265.1 conformance streams bit-for-bit; any stream outside
  progressive 8-bit 4:2:0 Main profile fails with a typed error.

## Related

- [shared-cabac-allows-and-pps-order](/quest/m2/h265-software-decoder/shared-cabac-allows-and-pps-order.md)
- [transforms-and-intra](/quest/m2/h265-software-decoder/transforms-and-intra.md)
- [inter-mc-and-mvp](/quest/m2/h265-software-decoder/inter-mc-and-mvp.md)
- [loop-filters-and-conformance](/quest/m2/h265-software-decoder/loop-filters-and-conformance.md)
- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - may move `rattle/kodecs_h265` to `kodecs-h265/`
