# [M] Optimize native-Rattle Opus decode, stereo deemphasis, and i16 output paths

## Goal

Close `kodecs-opus`'s profiled SILK decode, CELT stereo deemphasis, and `i16`
soft-clip/quantization gaps in native Rattle (`#![total]`, `#![never_panics]`,
zero `unsafe`, `no_more` steady-state), bringing SILK `f32` decode to parity
with `opurs` (`~0.40 ms/s` on `azure-arm`, down from `0.549 ms/s`) and
eliminating most of the `+0.240 ms/s` `i16` decode penalty (`1.61x–1.72x` vs
`opurs`, `1.11x–1.21x` vs `libopus-1.6.1-simd`) while staying 100% bit-exact
with scalar C `libopus 1.6.1`.

Non-goals: using FMA in deemphasis (preserves exact scalar IEEE-754 output);
changing `kodecs-opus`'s public API or multistream `Mapping` semantics;
optimizing FFT/MDCT/PVQ (owned by
[celt-rotation-fft-and-pvq](/quest/m2/opus-perf-parity/celt-rotation-fft-and-pvq.md));
or waiting for hardware `round_ties_even` in Rattle (tracked in
[kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155) and
[adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)).

## Plan

Every target below is directly grounded in `azure-arm` `perf` + `objdump`
profiles against `opurs` (`0.1.0`):

1. **SILK LPC synthesis critical-path break (`kodecs-opus/src/silk/synthesis.rt:151`)**:
   - `f1545_decode_frame` accounts for `44.06%` of `silk-wb` decode
     (`0.242 ms/s` vs `opurs`'s `0.106 ms/s`), with `71.4%` of its samples in
     `smull` + `adds` of `short_term_prediction::<10|16>`.
   - Reverse the `ORDER` LPC coefficients (`oldest..second_newest` in
     `a_older`, newest tap `a[0]` separate), sum the `ORDER - 1` older taps
     first in `i64` (initialized with `ORDER as i64 / 2`, using
     `(s_q14 as i64 * a_q12 as i64) >> 16` — bit-exact with sequential
     `smlawb` because integer addition is associative and the bias is fixed),
     and add `smulwb(newest_q14, a[0])` last. This cuts the loop-carried
     critical path from 16 dependent MACs per sample down to 1 MAC while
     keeping `newest_q14` in a register.
2. **Interleaved 2-channel CELT stereo `deemphasis` (`kodecs-opus/src/celt/decoder.rt:702`)**:
   - `f1106_deemphasis` accounts for `8.04%` of `celt-fb-stereo` decode
     (`0.138 ms/s` vs `opurs`'s `0.037 ms/s`, `3.7x` slower) because it runs
     channel 0 to completion then channel 1, fully serializing on the
     `fadd -> fmul` recurrence latency.
   - Add a dedicated stereo path (`channels == 2 && downsample == 1`) that
     advances both channels together in one loop (either dual scalar
     accumulators `m0`, `m1` or `f32x2`/`f32x4` lanes where exact IEEE-754
     mul-then-add order matches scalar `deemphasis`), doubling ILP and writing
     interleaved `[left, right]` pairs contiguously.
3. **Contiguous single-stream decode output fast path (`kodecs-opus/src/opus/player.rt:52,93`)**:
   - `f398_write` (`Output::write`) accounts for `2.82%` of `celt-fb-stereo`
     `f32` decode (`0.048 ms/s`) and `10.05%` of `i16` decode (`0.196 ms/s`).
     Because `mir2rs` lowers `&mut Output` to `*mut u8`, `f398_write` reloads
     the output slice pointer `[x0, #8]` on every sample and iterates one
     channel at a time with strided stores.
   - In `player.rt::decode`, detect standard single-stream identity layouts
     (`streams.len() == 1 && coded == channels` with `(coded == 1 && table[0]
     == 0) || (coded == 2 && table[0] == 0 && table[1] == 1)` — explicitly
     checking `coded == channels` so a coupled stream mapped to a single
     output channel such as `Mapping::new(1, 1, vec![0])` still takes the
     general channel-routing path, and adding a parity test for that mapping):
     - For `Output::Float`, decode directly into `&mut pcm[..samples * coded]`
       (or bulk-copy via contiguous slice copy if aliasing/scratch invariants
       require), eliminating the strided per-channel copy completely.
     - For `Output::Int`, convert the contiguous `pcm` slice in one vectorized
       pass instead of strided per-channel `pcm16` calls.
   - Even on multistream layouts (`surround-5.1`), bind `out_slice` outside
     the sample loop and keep channel writes tight.
4. **Vectorized `soft_clip` fast scan and branchless integer-bit `pcm16` (`kodecs-opus/src/opus/clip.rt:24`, `player.rt:28`, `float.rt:86`)**:
   - Currently `soft_clip` clamps every sample scalarly before scanning
     channel-by-channel for `|x| > 1.0`, and `pcm16` compiles to **27 scalar
     instructions + 2 conditional branches per sample** via software
     `float2int` (`+0.240 ms/s` on `celt-fb-stereo` `i16` vs `+0.028 ms/s` in
     `opurs`).
   - **Important `snek-v0.2.0` `mir2rs` constraint ([kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727)):**
     in pinned `snek-v0.2.0`'s generated `simd.rs`, float comparisons,
     `simd::abs`, float `Min`/`Max`, and float↔int `simd::cast` all fall back
     to per-lane scalar loops. Use `u32x4` / `i32x4` integer-bit SIMD (which
     lowers natively on NEON, SSE2, AVX2, and `wasm32 +simd128`) rather than
     those float ops:
     - In `clip.rt::soft_clip`, scan contiguous 4-sample blocks via `u32x4`
       bits: `abs_bits = bits & u32x4::splat(0x7fff_ffff)`, then check
       `abs_bits.simd_gt(u32x4::splat(0x3f80_0000))` (`1.0f32.to_bits()`),
       which flags both `|x| > 1.0` and `Inf`/`NaN` (`0x7f80_0000+`) in native
       SIMD. When no lane triggers and `memory` is zero (the overwhelmingly
       common case), skip clamping and `clip_channel` completely; otherwise
       fall back to the exact scalar `soft_clip` path so peak clipping and NaN
       handling remain 100% bit-exact.
     - Add a contiguous 4-wide `float2int16` helper in `player.rt` / `float.rt`
       that multiplies by `f32x4::splat(32768.0)` (native float SIMD `Mul`),
       extracts `bits: u32x4` (`sign = bits & 0x8000_0000`, `abs_bits = bits &
       0x7fff_ffff`), zeros `NaN` lanes (`abs_bits > 0x7f80_0000` -> `0`) and
       clamps magnitude uniformly in `u32x4` to `<= 0x4700_0000` (`32768.0`)
       using `simd_gt` + `select` (avoiding `u32x4`/`i32x4` `simd_min`/`simd_max`,
       which fall back to per-lane loops on SSE2 without AVX2),
       adds `f32x4::splat(8_388_608.0)` (`2^23`) in native `f32x4` `Add` so IEEE
       round-to-nearest-even places the rounded magnitude directly in the low
       23 mantissa bits of `sum.to_bits()`, reads `(sum_bits & 0x007f_ffff)`
       as `i32x4` (**no float-to-int `cast`**), restores sign with XOR/sub,
       clamps to `[-32768, 32767]` in `i32x4` via `simd_gt`/`simd_lt` +
       `select` (clamping `+32768` to `+32767` while keeping `-32768` exact),
       and narrows `i32x4 -> i16x4` (native integer `simd::cast`). Link
       [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) and
       [kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155) so
       [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
       simplifies this once hardware `round_ties_even` + `saturating_narrow`
       ship.
5. **Prove, verify, and benchmark**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-opus/mir/`
     records (`specs/Allows.antt` remains `("", no_more)` on all decode/DSP
     paths).
   - Verify 100% bit-exact parity: `nix develop --command just ci`,
     `just rattle-package`, `cargo test -p kodecs-opus --test alloc`,
     `cargo test -p kodecs-opus-harness` (including `12/12` RFC 8251 vectors,
     `i16.rs`, `decode_edges.rs`, `fec.rs`, `decode.rs` with NaN/Inf/clipping
     and `Mapping::new(1, 1, vec![0])` edge cases), and
     `kodecs-opus-harness/parity.sh` (native + `wasm32` scalar and `+simd128`).
   - Run ≥5 alternating gated A/B benchmark trials of
     `just bench -- -p kodecs-opus-harness --bench opus` comparing before/after
     on `silk-wb`, `hybrid-fb-stereo`, `celt-fb-stereo`, and `surround-5.1`
     (`f32` and `i16`) against `opurs-scalar`, `opurs-simd`, and
     `libopus-1.6.1-simd`, plus `kodecs-opus-harness/wasm-bench.sh` and
     `scripts/bench-size.sh` native and `wasm32 +simd128` sizes; revert any
     change that does not yield a real win or bloats binary size without
     proportional speedup.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, WASM parity/bench scripts, and gated A/B benchmarks.

## Required

- [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md) - provides the `decode_i16` benchmarks, `opurs-scalar`/`opurs-simd` baselines, and `wasm32` parity/timing scripts

## Related

- [celt-rotation-fft-and-pvq](/quest/m2/opus-perf-parity/celt-rotation-fft-and-pvq.md)
- [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
- [kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155) - hardware `round_ties_even`
- [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) - `mir2rs` float SIMD comparisons, `abs`, `min`/`max`, and float↔int `cast`
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` proved `noalias` & `saturating_narrow`
