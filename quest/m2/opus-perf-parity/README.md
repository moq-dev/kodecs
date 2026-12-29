# Close kodecs-opus performance gap to opurs in native Rattle

## Goal

Bring native-Rattle `kodecs-opus` to performance parity with `opurs-scalar`
(and decisively faster than NEON/AVX2 C `libopus-1.6.1-simd`) across SILK,
Hybrid, and CELT encode and decode (`f32` and `i16`) on `aarch64` and `x86_64`
without regressing `wasm32 +simd128` speed or binary size, while keeping the
entire codec in `#![total]` / `#![never_panics]` native Rattle with zero
`unsafe` in `.rt`, zero runtime dependencies in `kodecs-opus`, and 100%
bit-exact parity with scalar C `libopus 1.6.1`.

Once the `.rt` optimizations and upstream `mir2rs` / `rattle` codegen upgrades
land, re-measure the remaining gap to `opurs-simd` across `aarch64` and
`x86_64` before deciding whether the final ~10% FMA / horizontal-SIMD
reassociation tradeoff is worth pursuing.

Non-goals: introducing `unsafe` or hand-written arch intrinsics into
`kodecs-opus`; adding `opurs` as a runtime dependency of `kodecs-opus`; adding
Opus 1.5/1.6 neural features (DRED, Deep PLC, OSCE, BWE) or QEXT (`VISION.md`
anti-goal); switching `kodecs-opus` crates.io packaging off `mir2rs` onto
`mir2llvm` staticlibs (breaks offline plain-Cargo crates.io builds); or
relaxing scalar `libopus 1.6.1` bit-exactness before post-wave measurements
are in hand.

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` + `/quest-brainstorm` grounded
in `azure-arm` Neoverse-V3 `DotProd` benchmarks and `perf` + `objdump`
profiles):

- ✅ **Keep 100% scalar `libopus 1.6.1` bit-exactness in this wave and add a
  post-wave measurement gate before considering FMA/horizontal reassociation**
  — 7-trial alternating release benchmarks (`rustc 1.98.1`, `opt-level=3`,
  complexity `9`) on `azure-arm` showed `kodecs-opus` already matches
  `libopus-1.6.1-simd` on CELT encode (`0.98x–1.03x`) and all `f32` decode
  (`0.86x–1.03x`), while trailing `opurs-simd` by `1.33x–1.55x` on `f32` and
  `1.61x–1.72x` on `i16` decode — and **67%–100% of that gap is already
  present against `opurs-scalar` (`Arch::Scalar`)**. Closing the scalar/exact
  SIMD + `mir2rs` gap preserves cross-CPU determinism and exact differential
  testing first (rejected: trading away scalar bit-exactness upfront for
  FMA/horizontal SIMD; dropping Opus perf work outside `bump-snek-v0-3-0`).
- ✅ **File verified upstream `kixel-ai/snek` (`mir2rs`) and `kixel-ai/rattle`
  codegen/stdlib issues AND add dev-only `opurs` to unpublished
  `kodecs-opus-harness` benchmarks** — `perf`/`objdump` revealed systemic
  `mir2rs` gaps (scalar float `simd_gt` fallback, missing proved
  `noalias`/`inbounds`, `codec-simd-mir-ops` hardware lowering scoped only to
  `mir2llvm`, missing hardware `round_ties_even`/`floor` & `cold_path`) that
  affect all 14 native-Rattle crates shipping to crates.io and `wasm32 +simd128`
  via `mir2rs` (rejected: `mir2llvm`-only optimization; leaving `opurs` out of
  the unpublished benchmark harness; staying strictly inside `.rt` on
  `snek-v0.2.0`).
- ✅ **Sequence the `[S]` harness baseline (`opurs-scalar`/`opurs-simd`, `i16`
  benches, and `wasm32` parity/timing scripts) ahead of three parallel `[M]`
  `.rt` quests on pinned `snek-v0.2.0`, followed by one upstream-gated adoption
  and closing-gate quest** so every `.rt` quest verifies native speed against
  `opurs-scalar`/`opurs-simd` and `wasm32 +simd128` parity/speed mechanically
  without blocking on upstream releases (rejected: one monolithic Opus perf PR;
  waiting on `snek-v0.3.0` before starting `.rt` wins).

### Measured Baseline (`azure-arm`, aarch64 Neoverse-V3, `opt-level=3`, complexity `9`, ms/sec of audio)

| Workload | `kodecs-opus` | `opurs-simd` | `opurs-scalar` | `libopus-simd` | `kodecs / opurs-simd` |
|---|---:|---:|---:|---:|---:|
| Encode `silk-wb` (f32) | 8.302 | 5.538 | 6.442 | 6.552 | 1.50x |
| Encode `hybrid-fb` (f32) | 9.758 | 6.755 | 7.692 | 7.900 | 1.44x |
| Encode `celt-fb-stereo` (f32) | 6.999 | 5.142 | 5.690 | 7.055 | 1.36x |
| Encode `celt-10ms` (f32) | 7.554 | 5.464 | 6.014 | 7.406 | 1.38x |
| Decode `silk-wb` (f32) | 0.549 | 0.398 | 0.396 | 0.541 | 1.38x |
| Decode `celt-fb-stereo` (f32) | 1.715 | 1.110 | 1.230 | 1.687 | 1.55x |
| Decode `surround-5.1` (f32) | 4.886 | 3.218 | 3.675 | 4.815 | 1.52x |
| Decode `celt-fb-stereo` (**i16**) | 1.955 | 1.138 | 1.263 | 1.747 | 1.72x |
| Decode `silk-wb` (**i16**) | 0.688 | 0.410 | 0.412 | 0.569 | 1.68x |

### Shared Rules for Child Quests

- Keep every `.rt` module `#![total]`, `#![never_panics]`, zero `unsafe`, and
  certified `no_more` on steady-state encode, decode, concealment, reset, and
  DSP paths (`kodecs-opus/specs/Allows.antt`).
- Keep `kodecs-opus` at zero runtime dependencies and preserve 100% bit-exact
  output against scalar C `libopus 1.6.1` (`12/12` RFC 8251 vectors plus all
  `kodecs-opus-harness` encode, decode, loss, FEC, and `i16` parity suites).
- Because the three `.rt` quests all touch `kodecs-opus/mir/`, merge
  `origin/main` cleanly and rerun `just rattle-prove` on Linux whenever a
  parallel sibling lands first rather than resolving `mir/` digests by hand.
- Vet every speedup with ≥5 alternating gated A/B trials (`quest context perf`)
  reporting median and range on native (`just bench -- -p kodecs-opus-harness
  --bench opus` against `opurs-scalar`, `opurs-simd`, and `libopus-1.6.1-simd`)
  plus `kodecs-opus-harness/parity.sh` (executed `wasm32` scalar + `+simd128`
  parity), `kodecs-opus-harness/wasm-bench.sh` (`wasm32 +simd128` timing), and
  `scripts/bench-size.sh` native and `wasm32 +simd128` size checks; revert any
  non-win.

## Related

- [kixel-ai/snek#727](https://github.com/kixel-ai/snek/issues/727) - `mir2rs` float SIMD comparisons fall back to scalar
- [kixel-ai/snek#728](https://github.com/kixel-ai/snek/issues/728) - `mir2rs` proved `noalias`/`inbounds` and hardware SIMD lowering for `codec-simd-mir-ops`
- [kixel-ai/rattle#155](https://github.com/kixel-ai/rattle/issues/155) - IEEE float rounding ops (`round_ties_even`, `floor`, `trunc`) and `core::hint::cold_path`
- [kixel-ai/snek#729](https://github.com/kixel-ai/snek/issues/729) - `mir2rs` & `mir2llvm` lowering for `kixel-ai/rattle#155`
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - re-evaluates per-function x86-64 AVX2 on `kodecs-opus`
- [opus-box-no-more](/quest/m2/rattle-advanced-features/opus-box-no-more.md) - retires temporary `State<T>` `Vec` wrapper once `kixel-ai/rattle#144` ships
- [refresh-benchmarks-report](/quest/m2/refresh-benchmarks-report.md) - regenerates root `BENCHMARKS.md` after H.264 Rattle port
