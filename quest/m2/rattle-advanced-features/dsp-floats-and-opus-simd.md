# [M] Verified DSP floats, SIMD transcendentals, and bit-exact lane-parallel Opus SIMD

## Goal

Close `kodecs-opus`'s 18% encode speed gap vs `libopus-1.6.1-simd`
(`BENCHMARKS.md`: 5,382 vs 4,563 ns/item) with bit-exact lane-parallel
`std::simd` + `avx2 = true` and replace Opus's 4 host-libm escapes with
correctly rounded `f64::*_nearest`, while spiking `Simd::*_faithful`
transcendentals and `RattleFloats.Tracking` / `Solve.{Rat,Real}` finiteness
and range proofs on `kodecs-aec`, `kodecs-aac`, and `rattle/kodecs_yuv`.

Non-goals: relaxing `kodecs-opus`'s 100% bit-exact parity with scalar
libopus 1.6.1 (never substitute `Simd::*_faithful` or reassociate sums where
`12/12` RFC 8251 or `moq-audio` exact packet/sample parity would break);
adding neural/ML audio features (`VISION.md`); or breaking public Rust APIs
(owned by [anti-misuse-apis](/quest/m2/anti-misuse-apis/README.md)).

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ **Plan bit-exact lane-parallel `std::simd` + `avx2 = true` for
  `kodecs-opus` and replace its 4 host-libm escapes with `f64::*_nearest`**,
  keeping `cos_norm`/`exp2`/`log2` bit-exact and skipping `Simd::*_faithful`
  on Opus (rejected: keeping `kodecs-opus` purely scalar; skipping Opus
  float/SIMD changes).

Execution plan (all features verified mounted and available on pinned
`snek-v0.2.0` + Rattle `3237c1496b`):

1. **`kodecs-opus` deterministic `f64::*_nearest` + bit-exact lane-parallel SIMD**:
   - Replace the 4 direct host-libm `.to_bits()`/`f64::from_bits` escapes with
     Rattle's proved 0.5-ULP `f64::*_nearest`:
     - `kodecs-opus/src/celt/encoder/analysis.rt:278` (`.acos()` -> `acos_nearest`)
     - `kodecs-opus/src/opus/analysis.rt:524` (`.log10()` -> `log10_nearest`)
       and `897-898` (`.ln()` -> `ln_nearest`)
     - `kodecs-opus/src/silk/encoder/dsp.rt:26-37` (`log10_nearest`,
       `exp_nearest`, `exp2_nearest` / `powf` equivalent)
     Verify `kodecs-opus-harness` maintains 12/12 RFC 8251 + `moq-audio` exact
     encode/decode parity across x86-64, ARM64, and `wasm32` (leave
     `celt/math.rt`'s `cos_norm`/`exp2`/`log2` untouched to preserve exact
     libopus 1.6.1 rounding and avoid slow wasm32 FMA emulation).
   - Enable `avx2 = true` and `targets = ["host", "asan", "wasm32", "armv7", "simd"]`
     in `kodecs-opus/snek.toml`, and vectorize the already lane-parallel
     accumulators (where independent lanes compute disjoint lags/outputs so
     per-lane IEEE-754 summation order matches scalar libopus 1.6.1 bit for bit):
     - `src/celt/pitch.rt:14-24` (`xcorr_kernel` 4-lag) & `344-365`
       (`correlate_delays` 8-lane)
     - `src/celt/vq.rt:232-279` (`place_pulses` / `beats` 8-lane)
     - `src/opus/mlp.rt:37-50` (`gemm_accum`)
     - `src/silk/encoder/dsp.rt:80-99` (`lags` only — leave `inner_product` at
       L60-77 ordered because it is a horizontal reduction into one `f64`
       accumulator; only its multiplies may be vectorized without altering
       summation order) & `src/silk/encoder/nsq.rt:544-565` (`Lanes = [i32; 4]`)
   - Measure before/after `just bench` Opus encode/decode timing and stripped
     native/WASM binary size (`scripts/bench-size.sh`), ensuring zero parity
     regressions on `kodecs-opus-harness`.
2. **Spike `Simd::*_faithful` transcendentals on `kodecs-aec` & `kodecs-aac`**:
   - Benchmark and evaluate replacing:
     - `kodecs-aec/src/ns.rt:59-64` (`fade(x: f32x8)` 6-squaring `exp(-x)`
       approx) with `Simd::exp_faithful`
     - `kodecs-aac/src/levels.rt:10-33` (hand-rolled `log2`/`exp2` written
       for cross-host determinism) with `Simd::{log2,exp2}_faithful` (or
       `f64::*_nearest` for scalar calls)
   - **Cross-host bit-determinism gate**: `kodecs-aac/src/levels.rt` guarantees
     identical bits on every host and `kodecs-aec/src/test.rs` pins exact
     cross-target hashes; because `Simd::*_faithful` allows 1-ULP variation
     (e.g. FMA vs non-FMA rounding across x86-64 AVX2, SSE2, ARM64, and
     `wasm32`), require **bit-identical output across x86-64 SSE2, x86-64 AVX2,
     ARM64, and `wasm32 +simd128`** before keeping any `*_faithful`
     replacement, and add a cross-target AAC packet-hash test alongside AEC's
     existing hash pins. Also measure native + `wasm32 +simd128` speed and
     binary size and check `kodecs-aac-harness` conformance / `kodecs-aec-harness`
     AECMOS-48k metrics; keep only replacements that stay cross-host
     bit-identical without regressing speed, size, or quality, and record
     empirical measurements in PR `## Decisions`.
3. **Spike `RattleFloats.Tracking` & `RattleFloats.Solve.{Rat,Real}` finiteness/range proofs**:
   - Prove concrete numeric invariants (not just totality) on three bounded
     linear/polynomial kernels already in `.rt`:
     - `rattle/kodecs_yuv/src/scale.rt:29-98` (`weigh`: `total > 0`, finiteness,
       and Q14 `i16` weight bounds)
     - `kodecs-aec/src/limiter.rt` (`gain ∈ (0, 1]`, finite output) &
       `bank.rt::high_pass` (pole decay / finiteness)
     - `kodecs-aac/src/filterbank.rt` (finiteness given `LOUDEST` / `65536.0`
       input bounds, reducing `MaybeNan` bit-cast boilerplate where sound)
   - Assess proof time and maintainability, and file a focused follow-up issue
     (not a speculative quest) only if `May` tolerance-ε filterbank specs show
     clear ROI beyond `RattleFloats.Tracking`.
4. **Verification**:
   - Prove all edited crates on Linux (`just rattle-prove`), commit refreshed
     `mir/` records, run `nix develop --command just ci`, `just rattle-package`,
     `kodecs-opus-harness`, `kodecs-aac-harness`, `kodecs-aec-harness`, and
     `rattle/kodecs_yuv` accuracy tests.

## Hosts

- linux - run `just rattle-prove`, `just ci`, codec harnesses, benchmarks, and `just rattle-package`.

## Related

- [audio-stack-slots-and-finally](/quest/m2/rattle-advanced-features/audio-stack-slots-and-finally.md) - stack-copy cleanup in the same audio crates
- [proof-hygiene-and-table-reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - table proofs in `kodecs-opus` and `kodecs-aac`
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - per-function AVX2 dispatch lowers `avx2 = true` binary-size cost on Opus
- [kixel-ai/rattle#89](https://github.com/kixel-ai/rattle/issues/89) - upstream `//antt:solver` mounting for broader integer/fixed-point arithmetic proofs
