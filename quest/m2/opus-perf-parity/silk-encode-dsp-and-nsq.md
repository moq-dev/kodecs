# [M] Optimize native-Rattle SILK encode DSP (warped autocorr, LPC, Burg) and NSQ layout

## Goal

Close `kodecs-opus`'s profiled SILK and Hybrid encode bottlenecks in native
Rattle (`#![total]`, `#![never_panics]`, zero `unsafe`, `no_more`
steady-state) — targeting `warped_autocorrelation` (~18% of SILK encode),
`lpc_analysis_filter` (`5.7x` slower than `opurs`), `burg_modified` (`2.8x`
slower), and `nsq_del_dec` (`42%` of SILK encode, `11,354` instructions /
`~45 KiB` vs `opurs`'s `3,630`) — bringing `silk-wb` and `hybrid-fb` encode
to or past `opurs-scalar` (`6.44` / `7.69 ms/s` on `azure-arm`, down from
`8.30` / `9.76 ms/s`) and ahead of `libopus-1.6.1-simd` while staying 100%
bit-exact with scalar C `libopus 1.6.1`.

Non-goals: using hardware `widening_mul` for `smlawb_lanes` before
[kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) ships
(tracked in
[adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md));
allowing FMA or order-8 `nsq_noise_shape_feedback_loop` rounding divergence;
or changing `kodecs-opus`'s public API.

## Plan

Every target below is grounded in `azure-arm` `perf` + `objdump` profiles
against `opurs` (`0.1.0`):

1. **Blocked 2-subframe `f64x2` `warped_autocorrelation` (`kodecs-opus/src/silk/encoder/dsp.rt:137`, `analysis.rt:418`)**:
   - `perf annotate` showed `warped_autocorrelation` (inlined into
     `f312_encode_frame`) consumes ~18% of all `silk-wb` encode, reloading
     `state[0]` from `[sp, #13536]` on every pair because `mir2rs` cannot
     prove `state[0]` doesn't alias `state[i]` writes.
   - Hoist `state0` into a local, flip the loop order to block a pass of
     samples per allpass section (keeping `state`, `sum`, and `warped` in
     registers, matching `opurs`'s blocked algorithm without changing rounding
     order: `input + warping * state - warping * x`), and process pairs of
     subframes simultaneously in `f64x2` (SILK frames always have 2 or 4
     subframes; each lane keeps 100% exact scalar `f64` order for its
     subframe).
2. **Vectorized `lpc_analysis_filter` (`kodecs-opus/src/silk/encoder/dsp.rt:262,276`)**:
   - `f801_lpc_analysis_filter` takes `6.10%` of `silk-wb` encode (`0.51 ms/s`
     vs `opurs`'s `0.09 ms/s`, **`5.7x` slower**) because `mir2rs` raw pointers
     plus an in-loop `if ix < ORDER` branch prevent LLVM from vectorizing,
     whereas `opurs`'s scalar Rust auto-vectorizes 4×4 wide (16 samples/iter).
   - Split the `0..ORDER` zero-fill prefix from `ORDER..len` and compute
     `ORDER..len` explicitly in `f32x4` (4 consecutive output samples at once,
     accumulating taps `0..ORDER` in exact C order `s[ix] - sum(coef[k] *
     s[ix - 1 - k])` so every bit matches scalar `libopus 1.6.1`).
3. **Optimize `burg_modified` and `inner_product` (`kodecs-opus/src/silk/encoder/dsp.rt:63,307`)**:
   - `f1043_burg_modified` takes `5.46%` of `silk-wb` encode (`0.45 ms/s` vs
     `opurs`'s `0.16 ms/s`, `2.8x` slower).
   - Vectorize independent reflection-update loops in `burg_modified` with
     `f64x2` (each element updates independently in exact `f64` order) and
     verify `inner_product` / `autocorrelation` emit tight `f64x2` / `f32x4`
     code without extra pointer reloads or `f32 -> f64` conversion stalls.
4. **Tighten `nsq_del_dec` code footprint, stack spills, and `Slot` wrap (`kodecs-opus/src/silk/encoder/nsq.rt:188,550-586`)**:
   - `f150_quantize` takes `42.0%` of `silk-wb` encode (`3.49 ms/s` vs
     `opurs-scalar`'s `2.78 ms/s` and `opurs-simd`'s `1.91 ms/s`), compiles to
     **11,354 instructions (~45 KiB)** vs `opurs`'s `3,630` instructions,
     allocates a `12+ KiB` stack frame, and spends ~9% of its samples on
     `umulh` (`% DECISION_DELAY` = `% 40`) in `Slot::before` / `Slot::next`.
   - Replace `% DECISION_DELAY` in `Slot::before` and `Slot::next` with
     branchless wrap (`let sum = self.at + delay; if sum >= 40 { sum - 40 }
     else { sum }`; `if self.at == 0 { 39 } else { self.at - 1 }`), proved in
     bounds from `Slot`'s `at < 40` invariant.
   - Profile why `f150_quantize` expanded to `11,354` instructions (check
     excessive inlining/duplication of subframe/order loops and by-value
     `Paths` copies/zeroing) and factor cold/setup code or monomorphized
     inner loops cleanly to shrink code size, cut stack spills, and beat
     `opurs-scalar` (`2.78 ms/s`). Keep `smlawb_lanes` isolated in one helper
     so [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
     can swap it to hardware `widening_mul` in one place once
     [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) lands.
5. **Prove, verify, and benchmark**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-opus/mir/`
     records (`specs/Allows.antt` remains `("", no_more)`).
   - Verify 100% bit-exact scalar `libopus 1.6.1` parity: `just ci`,
     `just rattle-package`, `cargo test -p kodecs-opus --test alloc`
     (including `small_worker_stack` at 256 KiB — verify NSQ stack frame
     shrinks rather than grows!), full `kodecs-opus-harness` SILK/Hybrid
     encode + FEC + random tests, and `kodecs-opus-harness/parity.sh` (native
     + `wasm32` scalar and `+simd128`).
   - Run ≥5 alternating gated A/B trials on `kodecs-opus --bench kernels`
     (`nsq_del_dec`) and `kodecs-opus-harness --bench opus` (`silk-nb`,
     `silk-wb`, `silk-wb-stereo`, `silk-wb-60ms`, `silk-dtx`, `hybrid-fb`,
     `hybrid-fb-stereo` vs `opurs-scalar`, `opurs-simd`, and
     `libopus-1.6.1-simd`), plus `kodecs-opus-harness/wasm-bench.sh` and
     `scripts/bench-size.sh` native and `wasm32 +simd128` sizes; revert any
     non-win.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, WASM parity/bench scripts, and gated A/B benchmarks.

## Required

- [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md) - provides the `opurs-scalar`/`opurs-simd` benchmarks and `wasm32` parity/timing scripts

## Related

- [adopt-mir2rs-codegen-and-evaluate-fma](/quest/m2/opus-perf-parity/adopt-mir2rs-codegen-and-evaluate-fma.md)
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` proved `noalias` and hardware `widening_mul`
