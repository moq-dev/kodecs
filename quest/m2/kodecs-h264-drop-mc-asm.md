# [S] Drop kodecs-h264's naked-asm AVX2 MC tier and gate scalar kernels to tests

## Goal

Remove `Set::Asm` (the Linux-x86_64-only `#[unsafe(naked)]` AVX2 `w==16` luma motion-compensation duplicate of `Set::Intrinsics`) and its `justfile` unmangled-symbol `nm` check, gate `Set::Scalar` to `#[cfg(any(test, fuzzing, feature = "internals"))]`, and verify on x86_64 Linux via `just bench` that AVX2 `Set::Intrinsics` matches decode speed without regression (cutting ~300 LoC and the crate's only `naked_asm!`).

Non-goals: removing `Set::Intrinsics` (AVX2) or `Set::Baseline` (SSE2/NEON), removing the `internals` feature (handled separately by [release-plz-semver-features](/quest/m1/release-plz-semver-features.md) / [#513](https://github.com/moq-dev/kodecs/issues/513)), or changing Verus's `mc.rs` kernel contract.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Drop `Set::Asm` (Linux-only `naked_asm!` duplicate of AVX2 `Set::Intrinsics`), gate `Set::Scalar` to test/fuzz/`internals`, and benchmark `Set::Intrinsics` vs `Set::Asm` on x86_64 Linux to confirm parity (rejected: also dropping AVX2 `Intrinsics` + `internals`; keeping all 5 kernel sets).

Steps:

1. **Benchmark baseline before deleting**:
   - On x86_64 Linux with AVX2, run `just bench` on `kodecs-h264-harness` (`benches/kernels.rs`, comparing `Asm` vs `Intrinsics` on `w==16` luma filters) and `kodecs-h264-reference` (`benches/decode.rs`).
   - If `Set::Intrinsics` lags `Set::Asm` materially on whole-stream decode, tighten `kernels::intrinsics` (`core::arch` AVX2) to match rather than retaining `#[unsafe(naked)]` assembly, and report the measured before/after numbers in the PR.
2. **Delete `Set::Asm` and gate `Set::Scalar`**:
   - Delete `pub mod asm` (`kodecs-h264/src/decode/mc/kernels.rs:665-954`), `Set::Asm` (`src/decode/mc.rs:45`, `Kernels::new`, `Kernels::detect`, `Kernels::chroma`), and `Set::Asm` entries in `src/internals.rs`, `src/decode/mc/{fuzz,tests}.rs`, and `kodecs-h264-harness`.
   - Gate `Set::Scalar` and `kernels::scalar` behind `#[cfg(any(test, fuzzing, feature = "internals"))]` (removing the `#[cfg_attr(..., expect(dead_code))]` attribute at `src/decode/mc.rs:32-36`).
   - Remove the `nm` unmangled-symbol rlib check in `justfile:247-263` (and its `pkgs.jq` note if nothing else in `just test` uses `jq` — check before removing `jq` from `flake.nix`), since `kodecs-h264` will contain zero `naked_asm!` or `global_asm!`.
3. **Verify**:
   - Run `nix develop --command just ci` (including `just verify` Verus proofs on `mc.rs`), `just reference`, and paired `just bench main -- -p kodecs-h264-reference` on x86_64 Linux.

## Hosts

- linux - Verus proofs (`just verify`) and Linux-x86_64 `Set::Asm` baseline run on Linux
- x86_64 - benchmark AVX2 `Set::Intrinsics` against removed `Set::Asm`

## Related

- [Spike: Add typed decode_access_unit, shared Yuv420, borrowed Parser units, and IDR reporting to kodecs-h264](/quest/m2/kodecs-h264-api-spike.md) - sibling `kodecs-h264` breaking release
- [Move pure-Rust H.264 decode benches out of kodecs-h264-reference and add just profile](/quest/m2/kodecs-h264-pure-bench-and-profile.md) - decode benchmarking tooling
