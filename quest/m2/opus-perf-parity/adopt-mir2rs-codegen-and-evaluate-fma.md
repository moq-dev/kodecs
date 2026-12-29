# [M] Adopt upgraded mir2rs codegen in kodecs-opus and evaluate any remaining FMA gap

## Goal

Adopt the upstream `mir2rs` and `rattle` codegen/stdlib upgrades in
`kodecs-opus` — native float SIMD comparisons
([kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727)), proved
`noalias`/`inbounds` and hardware SIMD lowering for `codec-simd-mir-ops`
([kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728)), and
hardware `round_ties_even`/`floor` + `core::hint::cold_path`
([kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155),
[kixel-ai/snek#729](https://github.com/kixel-ai/snek/issues/729)) — retire the
temporary `.rt` workarounds from the first wave, and run an apples-to-apples
cross-architecture benchmark (`aarch64` + `x86_64` with per-function AVX2 +
`wasm32 +simd128`) against `opurs` and `libopus-1.6.1-simd` to determine
whether any remaining ~10% FMA / horizontal-SIMD gap justifies a follow-up
decision.

Non-goals: relaxing scalar `libopus 1.6.1` bit-exactness or enabling FMA
contraction in this PR (only measure and surface the post-wave residual gap as
a decision/issue if a material gap remains); or bumping the workspace `snek`
pin itself if an earlier pin-bump quest already updated `snek.toml`.

## Plan

1. **Adopt exact hardware `widening_mul` in SILK NSQ (`kodecs-opus/src/silk/encoder/nsq.rt:550`)**:
   - Replace `smlawb_lanes`'s 6-op split-16-bit software emulation with
     `widening_mul` (`i32x4 -> i64x4`, shifted right by 16 and added to `a`),
     lowering to native NEON `vmull_s32` / x86 `_mm_mul_epi32` / `wasm32`
     `i64x2_extmul_*` in `mir2rs` while staying 100% bit-exact with scalar
     `smlawb`.
2. **Adopt hardware `round_ties_even` / `floor` / `saturating_narrow` (`kodecs-opus/src/float.rt`, `opus/player.rt`, `celt/vq.rt`)**:
   - Replace the `(abs + 2^23) - 2^23` software `float2int` and branch-based
     `floor_int` emulations in `float.rt` and `player.rt` (`pcm16` /
     `float2int16`) with `round_ties_even`, `floor`, and `saturating_narrow`
     (`i32x4 -> i16x4`).
3. **Retire `pvq_search` bitcast workaround and add `cold_path()` (`kodecs-opus/src/celt/vq.rt:230-275`)**:
   - Replace the temporary `u32x4` unsigned-bit comparison workaround in
     `first_better` with native `f32x4`/`f32x8::simd_gt` (now lowered to
     hardware float SIMD compare by `kixel-ai/snek#727`) and add
     `core::hint::cold_path()` to the rare best-candidate update branch in
     `place_pulses` so small bands do not serialize on `fcsel`.
4. **Verify proved `noalias`/`inbounds` impact & prune redundant `.rt` workarounds**:
   - Inspect `objdump` / `perf` after `mir2rs` consumes proved
     `noalias`/`inbounds` (`kixel-ai/snek#728`) and verify pointer reloads in
     `Output::write` and loop auto-vectorization across SILK/CELT; delete any
     manual `.rt` boilerplate that becomes redundant without regressing speed.
5. **Cross-architecture post-wave benchmark & closing gate**:
   - Run `just rattle-prove`, `nix develop --command just ci`,
     `just rattle-package`, and `kodecs-opus-harness/parity.sh` (verifying
     100% scalar `libopus 1.6.1` bit-exact parity across native and `wasm32`
     scalar/`+simd128`, plus `no_more` steady-state proofs).
   - Run ≥5 alternating gated trials of
     `just bench -- -p kodecs-opus-harness --bench opus` on both `aarch64` and
     `x86_64` (with per-function AVX2 from `bump-snek-v0-3-0`), plus
     `kodecs-opus-harness/wasm-bench.sh` and `scripts/bench-size.sh` native
     and `wasm32 +simd128` sizes.
   - Record the complete post-wave table (`kodecs-opus` vs `opurs-scalar` vs
     `opurs-simd` vs `libopus-1.6.1-simd`, both `f32` and `i16`, noting
     explicitly whether per-function x86-64 AVX2 from `bump-snek-v0-3-0` is
     enabled in `kodecs-opus/snek.toml`) in the PR summary, and apply a
     three-way closing gate:
     1. **Target met**: `kodecs-opus` matches or beats `opurs-scalar` and
        `libopus-1.6.1-simd` across all measured `f32`/`i16` workloads on both
        `aarch64` and `x86_64`, sits within ~5% of `opurs-simd`, and shows no
        `wasm32 +simd128` regression -> close out the epic.
     2. **Residual gap is FMA / horizontal-SIMD only**: `kodecs-opus` matches
        or beats `opurs-scalar` everywhere, and any >5% gap to `opurs-simd`
        (or any residual gap to `libopus-1.6.1-simd`) is profiled as coming
        solely from FMA (`mul_add`) or horizontal SIMD reductions -> file a
        grounded `moq-dev/kodecs` issue presenting both the `opurs-simd` and
        `libopus-1.6.1-simd` gaps and the exactness tradeoff for a maintainer
        decision.
     3. **Non-FMA gap remains**: any workload still trails `opurs-scalar` or
        `libopus-1.6.1-simd` for non-FMA reasons, shows a >5% non-FMA gap to
        `opurs-simd` (e.g. remaining NSQ spills, missing x86-64 AVX2 dispatch,
        or other `mir2rs` codegen limits), or regresses `wasm32 +simd128` ->
        keep the epic open by rolling over a targeted follow-up quest (or
        filing a verified upstream `kixel-ai/snek` / `kixel-ai/rattle` issue)
        grounded in `perf` / `objdump` evidence rather than closing the epic
        with the Goal missed.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, WASM parity/bench scripts, and gated `aarch64` + `x86_64` benchmarks.

## Waiting

- kixel-ai/snek: [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) (`mir2rs` float SIMD comparisons, `abs`, `min`/`max`, and casts), [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) (`mir2rs` proved `noalias`/`inbounds` + hardware `codec-simd-mir-ops` lowering), and [kixel-ai/snek#729](https://github.com/kixel-ai/snek/issues/729) (`round_ties_even`/`floor`/`cold_path` lowering, after [kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155)) shipped in a `snek` release pinned in root `snek.toml`; verify with `gh issue view 727 728 729 -R kixel-ai/snek` and `snek.toml`.

## Required

- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - settles per-function x86-64 AVX2 evaluation on `kodecs-opus` before measuring the x86-64 closing gate
- [harness-opurs-baseline](/quest/m2/opus-perf-parity/harness-opurs-baseline.md) - provides the `opurs-scalar`, `opurs-simd`, and `i16` benchmark groups and `wasm32` parity/timing scripts this evaluation gate runs
- [decode-and-i16-fast-paths](/quest/m2/opus-perf-parity/decode-and-i16-fast-paths.md) - establishes the `.rt` decode and `i16` baseline before adopting hardware rounding/narrowing
- [celt-rotation-fft-and-pvq](/quest/m2/opus-perf-parity/celt-rotation-fft-and-pvq.md) - establishes the `.rt` CELT baseline and temporary `pvq_search` workaround to retire
- [silk-encode-dsp-and-nsq](/quest/m2/opus-perf-parity/silk-encode-dsp-and-nsq.md) - establishes the `.rt` SILK encode baseline and `smlawb_lanes` hook for `widening_mul`

## Related

- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md)
