# [M] Optimize native-Rattle CELT exp_rotation, FFT/MDCT, PVQ search, and CWRS decode

## Goal

Close `kodecs-opus`'s profiled CELT encode and decode bottlenecks in native
Rattle (`#![total]`, `#![never_panics]`, zero `unsafe`, `no_more`
steady-state) — targeting `exp_rotation` (`4.2x` slower than `opurs`),
FFT/MDCT (`1.9x` slower, `0` vector instructions in `bfly3`/`bfly4`),
`pvq_search` (`1.38x` slower than `opurs-scalar`), and
`cwrsi`/`quant_partition` (`25.7%` of CELT decode) — while preserving 100%
bit-exact parity with scalar C `libopus 1.6.1` across native and
`wasm32 +simd128`.

Non-goals: introducing FMA contraction or horizontal SIMD reassociation in
MDCT/FFT/`inner_prod` (evaluated after this wave in
[adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md));
changing `kodecs-opus`'s public API; or optimizing SILK encode/decode
(owned by sibling quests).

## Plan

Every target below is grounded in `azure-arm` `perf` + `objdump` profiles
against `opurs` (`0.1.0`):

1. **Register-carried `exp_rotation` (`kodecs-opus/src/celt/vq.rt:28,44`)**:
   - `f1845_exp_rotation` accounts for `7.53%` of `celt-fb-stereo` encode
     (`0.527 ms/s` vs `opurs`'s `0.125 ms/s`, **22% of the entire CELT encode
     gap** in one function) and `7.11%` of `celt-fb-stereo` decode
     (`0.122 ms/s` vs `0.029 ms/s`) because `rotate` loads and stores both
     `x[i]` and `x[i + stride]` every iteration, causing store-to-load
     forwarding stalls.
   - Rewrite `exp_rotation1` to:
     - Split `stride == 1` into a dedicated register-carried forward pass
       (`x1` stays in a register, only `x[i]` is written per step, then final
       `x[len - 1] = x1`) followed by a register-carried backward pass
       (matching exact scalar IEEE-754 operations while halving memory traffic).
     - For `stride > 1`, walk independent chains (`for start in 0..stride`)
       with `x1`/`x2` carried in registers; when `stride >= 4`, optionally
       process 4 independent chains at once with `f32x4` if A/B benchmarks
       confirm a net win without code bloat.
   - Mark `exp_rotation`'s early-return check (`k >= len || 2 * k >= len ||
     spread == SPREAD_NONE`) `#[inline]` at call sites so high-bitrate bands
     avoid function-call overhead.
2. **Explicit `f32x4` FFT butterflies and MDCT rotations (`kodecs-opus/src/celt/fft.rt:104-233`, `mdct.rt:42-146`)**:
   - Inverse MDCT + FFT takes `21.77%` of `celt-fb-stereo` decode (`0.373 ms/s`
     vs `opurs`'s `0.196 ms/s`, `1.9x` slower); `objdump` showed `f586_bfly4`
     and `f587_bfly3` emit **0 vector instructions** because `mir2rs` strips
     `noalias` and twiddles are indexed with runtime stride.
   - Vectorize `bfly4` (`m >= 4`), `bfly3` (`m >= 4`), and `bfly5` (`m >= 4`)
     with explicit `f32x4` lanes over deinterleaved `(re: f32x4, im: f32x4)`
     blocks (loading 4 consecutive `Cpx` points + 4 twiddles per step), keeping
     exact IEEE-754 `(r*tr - i*ti, r*ti + i*tr)` mul-then-add/sub order so
     every output bit matches scalar `libopus 1.6.1` across x86-64, aarch64,
     and `wasm32 +simd128`.
   - Vectorize `mdct::forward` and `mdct::backward` pre-rotation,
     post-rotation, and TDAC overlap mirror (`OVERLAP / 2 = 60`, divisible by
     4) in `f32x4`, preserving exact scalar rounding.
3. **Fix `pvq_search` scalar fallback & tighten `cwrsi` / `quant_partition` (`kodecs-opus/src/celt/vq.rt:161-275`, `cwrs.rt:110`, `bands.rt:616`, `rate.rt:73`)**:
   - `f168_pvq_search` takes `13.68%` of `celt-fb-stereo` encode (`0.958 ms/s`
     vs `opurs-scalar`'s `0.695 ms/s`, `1.38x` slower) because `mir2rs`'s
     `simd.rs` silently falls back to a scalar loop for `f32x8::simd_gt`
     ([kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727)).
   - In `first_better`, benchmark `f32x4` (single 128-bit register on NEON,
     SSE2, and `wasm32`) vs `f32x8` using exact unsigned `u32x4` / `u32x8` bit
     comparison (`left.to_bits().simd_gt(right.to_bits())`) as a safe
     block-skip filter: because `yy >= 1.0`, `y >= 0.0`, and `rxy * rxy >= 0.0`
     (`+0.0`, never `-0.0`), finite non-negative `f32` order matches unsigned
     `u32` order, and any `NaN` in `left` (`0x7fc0_0000+`) triggers a harmless
     false-positive fallthrough into the exact IEEE-754 scalar scan (never a
     false negative). Document this invariant and link
     [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) so
     [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
     retires the bitcast once `mir2rs` lowers float SIMD compares natively.
   - Vectorize the `signx`/`abs`/`iy = 0`/`y = 0` setup and final sign-restore
     loops in `pvq_search` using `u32x4` / `i32x4` bit operations (`abs_bits =
     bits & 0x7fff_ffff`, sign bit via `bits >> 31` — avoiding `snek-v0.2.0`'s
     scalar `simd::abs` and float-compare fallbacks,
     [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727), and
     handling both `-0.0` and negative `NaN` identically to `x[j] < ZERO`:
     `sign != 0 && abs_bits != 0 && abs_bits <= 0x7f80_0000`),
     and simplify `floor_int(rcp * x[j])` for non-negative `rcp * x[j]` (where
     truncation equals floor).
   - Profile `f1669_quant_partition` (`25.71%` of CELT decode = `0.441 ms/s`,
     including `cwrsi` and `bits2pulses`) and remove redundant bounds/clamping
     or unnecessary copies in `cwrs.rt`, `bands.rt`, and `rate.rt` where
     A/B kernel + end-to-end benches show measurable wins.
4. **Prove, verify, and benchmark**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-opus/mir/`
     records (`specs/Allows.antt` remains `("", no_more)`).
   - Verify 100% bit-exact scalar `libopus 1.6.1` parity across all tests
     (`just ci`, `just rattle-package`, `kodecs-opus-harness` including
     `12/12` RFC 8251 vectors, `encode.rs`, `encode_random.rs`, `decode.rs`,
     and NaN/Inf/-0.0 PVQ edge cases) plus `kodecs-opus-harness/parity.sh`
     (native + `wasm32` scalar and `+simd128`).
   - Run ≥5 alternating gated A/B trials on both `kodecs-opus --bench kernels`
     (`fft`, `mdct/forward`, `mdct/backward`, `pvq_search`) and
     `kodecs-opus-harness --bench opus` (`celt-fb`, `celt-fb-stereo`,
     `celt-10ms`, `celt-2.5ms`, `celt-auto`, `surround-5.1` vs `opurs-scalar`,
     `opurs-simd`, and `libopus-1.6.1-simd`), plus
     `kodecs-opus-harness/wasm-bench.sh` and `scripts/bench-size.sh` native
     and `wasm32 +simd128` sizes; revert any non-win.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, WASM parity/bench scripts, and gated A/B benchmarks.

## Required

- [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md) - provides the `opurs-scalar`/`opurs-simd` benchmarks and `wasm32` parity/timing scripts

## Related

- [decode-and-i16-fast-paths](/quest/m2/opus-perf-parity/decode-and-i16-fast-paths.md)
- [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
- [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) - `mir2rs` float SIMD comparison, `abs`, `min`/`max`, and cast fallbacks
- [kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155) - `core::hint::cold_path` and `floor`
