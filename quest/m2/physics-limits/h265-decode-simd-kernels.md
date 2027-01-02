# [M] Overhaul kodecs-h265 decode SIMD kernels (transform, wide deblock, narrow MC) to match/beat FFmpeg

## Goal

Close `kodecs-h265`'s measured **1.25×–1.81× single-threaded decode gap to
FFmpeg** (Ryzen 9 9950X: `AMP_B_Samsung_7` `298.7 ms` vs `164.6 ms`,
`WPP_A_ericsson_MAIN_2` `19.88 ms` vs `12.78 ms`, `SAO_D_Samsung_5` `96.18 ms`
vs `75.83 ms`, `DBLK_C_SONY_3` `116.2 ms` vs `93.27 ms`) by profiling and
optimizing the verified SIMD bottlenecks in `kodecs-h265`'s Rattle core —
eliminating redundant stack copies/transposes and wide `i32` pressure in the
partial-butterfly IDCT (`transform.rt`), widening 64-bit `i16x4` deblocking +
scalar transpose (`loop_filter.rt`, `filter.rt`), and tightening `i32`-widened
2D MC vertical filtering (`mc.rt`) — while preserving 136/136 bit-exact ITU-T
H.265.1 MD5 conformance, `#![total]` / `#![never_panics]` proofs, and `wasm32
+simd128` parity.

Non-goals: multi-threaded WPP/Tile decode (owned by
[h265-decode-wpp-tile-threading](/quest/m2/physics-limits/h265-decode-wpp-tile-threading.md));
decoder buffer pooling or `avx2 = "leaves"` size budgets (owned by
[h265-decoder-pooling-and-size-budgets](/quest/m2/h265-decoder-pooling-and-size-budgets.md));
or expanding beyond progressive 8-bit 4:2:0 Main profile.

## Plan

1. **Profile `kodecs-h265` vs FFmpeg and compute ALU/bandwidth ceilings**:
   - Profile all 6 benchmark streams (`AMP_B_Samsung_7`, `DBLK_C_SONY_3`,
     `DELTAQP_C_SONY_3`, `SAO_D_Samsung_5`, `SDH_A_Orange_4`,
     `WPP_A_ericsson_MAIN_2`) on x86-64 and ARM64 Linux with `perf` / `swole`
     to break down cycles across CABAC, IDCT, MC, intra, deblocking, and SAO.
2. **Tighten partial-butterfly IDCT copies, transposes, and register pressure (`kodecs-h265/src/decode/transform.rt:204-335`)**:
   - `cosines()` already implements the odd-even partial butterfly stopping at
     `down` and `Block::start` already clears only `1 << log2_size` rows, so
     focus strictly on the profiled overhead in `transform()` and `pass()`:
     eliminate the redundant stack copies and double transposes
     (`rows -> columns -> transposed -> turned -> transposed -> self.rows`)
     using in-place / fused SIMD transposes, evaluate `i16` pairwise
     multiply-add (`pmaddwd` / `dot_pairs`) and register-pressure reductions in
     `pass()`/`cosines()`, and keep only measured wins.
   - File or link [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728)
     if `i16 -> i32` pairwise multiply-add (`pmaddwd` / `dot_pairs`) remains a
     profiled `mir2rs` codegen gap.
3. **Widen deblocking from 64-bit `i16x4` + scalar transpose (`kodecs-h265/src/decode/loop_filter.rt:19, 59-106`, `filter.rt:134-142`)**:
   - Widen `deblock_edge` from `Simd<i16, 4>` (1/4 AVX2 width, 1/2 SSE2/NEON
     width) to 8-lane or 16-lane SIMD (`i16x8`/`i16x16`) filtering adjacent
     4-line segments together, and replace `gathered()`'s scalar 4×8 vertical
     edge transpose with a vectorized SIMD transpose.
4. **Tighten motion compensation (`kodecs-h265/src/decode/mc.rt:96-200`)**:
   - Profile `filtered()` (8-tap luma / 4-tap chroma) and 2D vertical
     `tapped()`; narrow 1D/2D intermediate vector operations and eliminate
     unnecessary `i32` widening / register spills where 16-bit signed ranges
     suffice (or document the exact `vpmaddubsw`/`dot_pairs` gap in
     [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728)).
   - Check `kodecs-h265/snek.toml` `avx2-roots` so every hot transform, MC,
     deblock, and SAO kernel enters AVX2 once per block/CTU rather than per
     4-line sub-call.
5. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-h265/mir/`
     records.
   - Record ≥5 alternating gated A/B trials on x86-64 and ARM64 Linux comparing
     `kodecs-h265` vs FFmpeg across all 6 streams, plus `wasm32 +simd128`
     parity and `scripts/bench-size.sh` size deltas.
   - Run `nix develop --command just ci`, `just reference` (136/136 ITU-T
     H.265.1 MD5 + 11/11 Main 10 refusals), and `just rattle-package kodecs-h265`.

## Hosts

- linux - run `just rattle-prove`, x86-64 and ARM64 `h265_decode` benchmarks vs FFmpeg, `just reference`, `just ci`, and `just rattle-package kodecs-h265`.
- x86_64 - profile AVX2 IDCT/deblock/MC against FFmpeg.

## Related

- [h265-decoder-pooling-and-size-budgets](/quest/m2/h265-decoder-pooling-and-size-budgets.md) - pools decoder buffers and switches `snek.toml` to `avx2 = "leaves"`
- [h265-decode-wpp-tile-threading](/quest/m2/physics-limits/h265-decode-wpp-tile-threading.md) - adds multi-core WPP/Tile parallelism on top of fast single-thread kernels
- [rbsp-bitstream-and-cabac-physics](/quest/m2/physics-limits/rbsp-bitstream-and-cabac-physics.md) - speeds up shared CABAC `Engine` and `unescape`
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` `dot_pairs` (`pmaddwd`/`pmaddubsw`) and `noalias`/`inbounds`
