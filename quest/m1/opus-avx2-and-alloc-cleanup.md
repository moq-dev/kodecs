# [S] Revert crate-wide Opus AVX2 bloat, fix test dispatch race, and reconcile Allows.antt

## Goal

Recover the +708 KiB (+80%) native binary bloat from crate-wide `avx2 = true`
in `kodecs-opus` (PR `#823`), eliminate its racy process-wide `allow_avx2`
toggle inside the parallel `kodecs-opus --lib` test binary, verify whether
Opus's four `std::simd` loops justify their +64 KiB `wasm32 +simd128` size
cost, reconcile `#822`'s `kodecs-opus` `.rt` `Box` constructor allocations with
`specs/Allows.antt` (`#821`), and lock `kodecs-aac-harness/parity.sh`.

Non-goals: reverting `#823`'s four `f64::*_nearest` host-libm escape removals,
`kodecs-aec/proofs/HighPass.antt`, the `kodecs-aac-harness` public packet pin,
or the `kodecs-opus` `wasm32 +simd128` clippy check; enabling per-function AVX2
before `snek-v0.3.0` ships (tracked in
[bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md)).

## Plan

Decided 2026-12-29 (maintainer, `/quest-plan` audit of `#822` and `#823`,
amending the 2026-12-28 `avx2 = true` decision in
[rattle-advanced-features/README.md](/quest/m2/rattle-advanced-features/README.md)):

- ✅ Revert crate-wide `avx2 = true` and the racy in-lib `allow_avx2` test in
  `kodecs-opus` until `snek-v0.3.0` per-function AVX2 ships, audit whether
  Opus's four `std::simd` loops earn their +64 KiB WASM delta, reconcile
  `#822`'s Opus constructor allocations with `#821`'s `Allows.antt`, and add
  `--locked` to `kodecs-aac-harness/parity.sh` (rejected: reverting `#823`
  wholesale; keeping +708 KiB native bloat until `snek-v0.3.0`).

1. **Remove crate-wide `avx2 = true`, update docs, and remove the in-lib `allow_avx2` race**:
   - Delete `avx2 = true` from `kodecs-opus/snek.toml:4` (on pinned
     `snek-v0.2.0`, crate-wide `avx2 = true` duplicates the entire Opus codec,
     growing native stripped round-trip from 887 KiB to 1,595 KiB and decode
     from 558 KiB to 768 KiB for 0% wall-clock gain in `#823`).
   - Update `kodecs-opus/README.md:92-93` so it no longer claims x86-64
     selects AVX2 at runtime.
   - Remove the process-wide `crate::simd::allow_avx2(false)` /
     `allow_avx2(true)` mutation from `kodecs-opus/src/safe/test/kernels.rs:18-20`
     (which races against all other tests running in parallel in the `--lib`
     binary). Keep the deterministic kernel parity checks (`pitch_xcorr`,
     `place_pulses`, `gemm`, `silk`, `celt_packets`) running under default
     dispatch. When per-function AVX2 is re-evaluated under `snek-v0.3.0`,
     forced-dispatch checks belong in a separate test binary (matching
     `kodecs-h264-harness` `#781` and `kodecs-rbsp-harness` `#785`).
2. **Audit Opus's four `std::simd` loops on native and `wasm32 +simd128`**:
   - With `avx2 = true` removed, measure stripped native sizes via
     `scripts/bench-size.sh`, stripped `wasm32 +simd128` round-trip size via a
     standalone wasm probe (`scripts/bench-size.sh` only probes H.264 on wasm),
     and `celt-10ms` encode/decode timings (native + Node `wasm32 +simd128`)
     comparing the four vectorized loops (`celt/pitch.rt`, `celt/vq.rt`,
     `opus/mlp.rt`, `silk/encoder/{dsp,nsq}.rt`) against scalar.
   - Keep loops that deliver a measurable wall-clock gain without regressions;
     revert any loop that bloats `wasm32 +simd128` without a real speedup.
     Preserve `#823`'s four `f64::*_nearest` replacements unconditionally.
3. **Reconcile `#822`'s `kodecs-opus` `.rt` constructor allocations with `Allows.antt`**:
   - `#822` moved `Box::try_new_in` into `kodecs-opus/src/opus/{encoder,stream,player}.rt`
     (updated in [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md)
     so the two quests agree).
   - Ensure `kodecs-opus/specs/Allows.antt` certifies every steady-state
     encode, decode, conceal, reset, and DSP function as `no_more` while
     scoping `opus_encoder`, `opus_stream`, and `Streams::new` as
     `fallible_allocations`—or eliminate `.rt` heap allocation via in-place
     shell init so the entire crate is `no_more` while preserving the 256 KiB
     worker-stack test (`kodecs-opus/tests/alloc.rs`). Record the measured
     stack high-water mark and chosen `Allows.antt` boundary in PR `## Decisions`.
4. **Lock `kodecs-aac-harness/parity.sh`**:
   - `#823` wired `./kodecs-aac-harness/parity.sh` into `just/gate.just:403`
     without `--locked` (unlike `kodecs-aec-harness/parity.sh` fixed in
     `#798`). Add `--locked` to every `cargo test` and `cargo build` invocation
     in `kodecs-aac-harness/parity.sh`.
5. **Verification**:
   - Prove `kodecs-opus` on Linux (`just rattle-prove`), commit refreshed
     `kodecs-opus/mir/` records, and run `nix develop --command just ci`,
     `just rattle-package`, `kodecs-opus-harness` bit-exact libopus 1.6.1
     parity (including all 12 RFC 8251 vectors), `kodecs-opus/tests/alloc.rs`,
     and before/after native (`scripts/bench-size.sh`) + `wasm32 +simd128`
     probe measurements.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just rattle-package`, libopus parity, and size/speed measurements.

## Related

- [audio-inplace-init-size](/quest/m1/audio-inplace-init-size.md) - sibling `#822` static-blob cleanup for `kodecs-aac` and `kodecs-aec`
- [bump-snek-v0-3-0](/quest/m2/rattle-advanced-features/bump-snek-v0-3-0.md) - re-evaluate per-function AVX2 on `kodecs-opus` once `snek-v0.3.0` ships
- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - `kodecs-opus` `specs/Allows.antt` coordination
- [kixel-ai/snek#653](https://github.com/kixel-ai/snek/issues/653) - process-wide SIMD dispatch test race
