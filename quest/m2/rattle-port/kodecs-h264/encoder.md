# [M] Port the kodecs-h264 encoder analysis and frame pipeline to native Rattle

## Goal

Port the remaining Constrained Baseline and Main (CABAC) encoder analysis,
motion search, macroblock coding, and frame-pipeline cores to proven native
Rattle behind a thin `std::thread` row-parallel Rust shell, preserving
1..N-thread byte identity, clean-room compliance, bit-exact conformance, and
`just compression` BD-rate and speed parity.

## Plan

Decided 2026-12-26 (maintainer, `/quest-plan`) and further split 2026-12-28
(`/quest-plan` parallelism audit): CABAC/bits/rate moved to
[encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
(Wave 1) and `syntax/write.rs` + `encode/{cavlc,slice}.rs` moved to
[syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
(Wave 2). Because
[intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
and
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
already provide `decode::intra`, `decode::deblock`, `decode::picture`,
`decode::state`, and `decode::macroblock`, this quest no longer needs to wait
on [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) and runs
in parallel with it in Wave 3.

- Port `kodecs-h264/src/encode/{macroblock,macroblock/inter,intra,transform,mod}.rs`,
  the remaining `kodecs-h264/src/encode/kernels.rs` SIMD kernels
  (`Kernels::{across, halves, sads}`, retiring their handwritten `unsafe`
  AVX2/NEON intrinsics with vectorized `.rt` kernels and scalar differential
  twins) and `Block` helpers (`sums`, `repeats`, `deviation`), and the pure
  computational logic of `encode/{halves,scroll}.rs` (half-pel band
  averaging/coordination math and row/column run-sum scroll bounds) to
  `#![total]` / `#![never_panics]` `.rt` modules, integrating with
  `encode_cabac.rt`, `encode_bits.rt`, `encode_rate.rt`, `write.rt`,
  `encode_cavlc.rt`, `encode_slice.rt`, `intra.rt`, `deblock.rt`, and
  `transform` / `kernels`.
- Keep `encode/rows.rs`'s `std::thread` row-parallel dispatch, `encode/halves.rs`
  and `encode/scroll.rs`'s `OnceLock`/`AtomicUsize`/`Mutex` cross-thread cache
  synchronization, and `encode/colour.rs`'s thin `#[repr(u8)]` public enum
  wrappers in `#[forbid(unsafe_code)]` Rust shell modules.
- Preserve deterministic 1..N-thread byte identity and all landed encoder
  capabilities on `main` (half-pel caching, scroll screen-content search,
  Main/CABAC encoding, `Rate::Variable` IDR model, and complexity ME reuse).
- For `encode/macroblock/inter.rs`'s single call to
  `decode::slice::inter::chroma_padded` (25 lines over already-proven
  `crate::api::chroma` plus edge clamping), implement a proven Rattle
  edge-clamped chroma helper without editing `decode/slice/inter.rs`'s core
  logic; if `decoder-core.md` has not yet landed, narrow
  `decode/slice/inter.rs:708`'s `#[cfg(any(test, feature = "encode"))]` to
  `#[cfg(test)]` so `clippy -D warnings` stays clean.
- If this quest is the final remaining child in
  `quest/m2/rattle-port/kodecs-h264/` (after
  [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) has
  landed), clean up any remaining unused items in `decode/tables.rs`, finalize
  `kodecs-h264/README.md`, and file the upstream `kixel-ai/rattle2` retirement
  issue for `rattle/kodecs_h264` and `rattle/h264_transform` once unique parity
  vectors are permanent tests here.
- Prove on Linux, commit refreshed `kodecs-h264/mir/` records, verify 99/99
  conformance in debug, release, ASan, and `wasm32`, run `just reference`,
  `just compression` BD-rate and speed on x86-64, ARM64 NEON, and `wasm32`
  `simd128`, run `nix develop --command just ci`, and verify offline
  `cargo package` without `snek`.

## Hosts

- linux - run encoder, compression, conformance, and Rattle proof checks here.

## Required

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
- [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)

## Related

- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - parallel Wave 3 sibling
