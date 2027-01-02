# [M] Push single-threaded kodecs-h264 decode past FFmpeg with 16-lane AVX2 deblock and wider IDCT

## Goal

Push single-threaded `kodecs-h264` software decode past FFmpeg (beyond
[h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md)'s pre-port
target of `39.5 ms` / `67.2 ms` / `210.4 ms`, which still trails FFmpeg's
`33.3 ms` / `56.9 ms` / `186.7 ms` by 13%–19%) purely inside `kodecs-h264`'s
native Rattle core (`deblock.rt`, `transform_inverse.rt`, `decode_cabac.rt`,
`decode_cavlc.rt`, and `kodecs-h264/snek.toml` `avx2-roots`), preserving 99/99
bit-exact ITU-T H.264.1 conformance, zero-latency macroblock-streaming decode,
and `#![total]` / `#![never_panics]` proofs without conflicting with
[kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md).

Non-goals: introducing hand-written `unsafe` SIMD in `.rt`; adding Rust-side
thread pools into `decode/decoder.rs` while `kodecs-h264-decoder-and-syntax` is
moving `decoder.rs` into `.rt` (multi-threaded H.264 decode waits on native
Rattle `std::thread` via [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933));
breaking macroblock-streaming incremental decode latency (`kodecs_packets`); or
relaxing bit-exact conformance or OOM atomicity.

## Plan

1. **Profile post-`#937` baseline and compute per-MB cycle budgets**:
   - Inspect `kodecs-h264` after `#937` recovery lands using `swole sim` /
     `swole inspect` on `kodecs-h264-harness --bench decode` and `perf` against
     FFmpeg on `BA1_FT_C`, `HCAFR4_HHI_A`, `nvenc-camera-baseline-720p`, and
     `nvenc-camera-high-1080p`.
   - Break down cycles per macroblock across entropy (CABAC/CAVLC), inverse
     transform/residual add, motion compensation, intra prediction, and
     deblocking, comparing each stage against hardware SIMD/port ceilings.
2. **Widen hot decode kernels to full 256-bit AVX2 / 128-bit NEON width**:
   - Upgrade `kodecs-h264/src/deblock.rt:104-180` from 8-line `i16x8` (half
     AVX2 width, two passes + two transposes per 16-pixel luma edge and
     separate Cb/Cr passes) to 16-line `i16x16` (filtering a full 16-pixel
     luma edge or packed 8 Cb + 8 Cr lines in a single vector pass) where not
     already landed by `#937`.
   - Widen `kodecs-h264/src/transform_inverse.rt:10-25, 101-135` 4×4 inverse
     transform from `i32x4` (128-bit single block) to `i16x8`/`i16x16` (2–4
     blocks simultaneously) and add `transform_inverse::{inverse4x4,inverse8x8}`
     and `decode_residual::{add_block,add_block8}` to `kodecs-h264/snek.toml`
     `avx2-roots` so hot calls avoid per-block runtime dispatch.
   - Adopt `rbsp` zero-copy `unescape` and cached `BitReader` / faster CABAC
     from [rbsp-bitstream-and-cabac-physics](/quest/m2/physics-limits/rbsp-bitstream-and-cabac-physics.md)
     (and profile any remaining CABAC/CAVLC overhead in `decode_cabac.rt` /
     `decode_cavlc.rt`).
   - File a grounded `kixel-ai/snek` issue (with disassembly and measured gap)
     for any residual `mir2rs` codegen wall that keeps a kernel behind FFmpeg
     after algorithmic/SIMD widening.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h264/mir/`
     records.
   - Record ≥5 alternating gated A/B trials comparing `kodecs` vs `ffmpeg`
     across `BA1_FT_C`, `HCAFR4_HHI_A`, `nvenc-camera-baseline-720p`, and
     `nvenc-camera-high-1080p`, plus `scripts/bench-size.sh` native &
     `wasm32 +simd128` size deltas.
   - Run `nix develop --command just ci`, `just reference`, and
     `just rattle-package kodecs-h264`.

## Hosts

- linux - run `just rattle-prove`, `swole sim`/`swole bench`, `just reference`, `just ci`, and `just rattle-package kodecs-h264`.
- x86_64 - compare AVX2 decode timing directly against FFmpeg and `BENCHMARKS.md`.

## Required

- [h264-decode-perf-recovery](/quest/m1/h264-decode-perf-recovery.md) - establishes the post-recovery decode baseline in the same `.rt` kernels
- [split-h264-decode-bench-for-swole-sim](/quest/m1/split-h264-decode-bench-for-swole-sim.md) - provides `kodecs-h264-harness --bench decode` for deterministic `swole sim` / `swole inspect`

## Related

- [rbsp-bitstream-and-cabac-physics](/quest/m2/physics-limits/rbsp-bitstream-and-cabac-physics.md) - register-cached `BitReader`, zero-copy `unescape`, and faster CABAC `Engine`
- [kodecs-h264-decoder-and-syntax](/quest/m2/shrink-rust-shells/kodecs-h264-decoder-and-syntax.md) - ports remaining `decode/decoder.rs` orchestration into `.rt`
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` `noalias`/`inbounds` and hardware `codec-simd-mir-ops` lowering
