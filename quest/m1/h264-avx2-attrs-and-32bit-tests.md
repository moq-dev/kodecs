# [S] Fix kodecs-h264 AVX2 helper attrs, 32-bit MC test shift, and missing SIMD-vs-scalar tests

## Goal

Ensure `kodecs-h264`'s AVX2 `__m256i` helpers declare an explicit AVX2 target
feature context, make `kodecs-h264`'s unit tests compile and preserve the
short-plane bounds check on 32-bit targets (`wasm32`, `i686`, `armv7`), and
close the remaining direct SIMD-vs-scalar test gaps.

Non-goals: adding new SIMD instruction sets (AVX-512, SVE, or `wasm32`
`simd128`), changing `#[cfg]` gates for unused targets (`-sse2`, `aarch64_be`),
rewriting motion compensation or transforms ahead of their native Rattle ports,
or expanding Verus proofs beyond the existing `AGENTS.md` surface.

## Plan

Verified defects on `origin/main`:

1. **Missing `#[target_feature(enable = "avx2")]` on `__m256i` helpers**
   (`kodecs-h264/src/decode/mc/kernels.rs:473-507`):
   - `intrinsics::store`, `intrinsics::tap6`, and `intrinsics::store_half` take
     or return `__m256i`/`__m128i` and invoke `_mm256_*`/`_mm_*` intrinsics
     without `#[target_feature(enable = "avx2")]`, relying solely on
     `#[inline(always)]` into `h16`/`v16`/`hv16`.
   - Fix: annotate `store`, `tap6`, and `store_half` with
     `#[inline]` and `#[target_feature(enable = "avx2")]` (matching
     `encode/kernels.rs:302-470`, `decode/mc/simd.rs`, and
     `decode/transform/simd.rs`) so LLVM always lowers `__m256i` calls and
     intrinsics under an explicit AVX2 feature context.

2. **32-bit compile-time shift overflow in MC bounds test**
   (`kodecs-h264/src/decode/mc/tests.rs:57-59`):
   - `interpolate_refuses_blocks_outside_its_planes` assigns
     `tall.height = 1 << 40` and `Block { y: 1 << 39, ..block }` on `usize`,
     which fails to compile with `arithmetic_overflow` on 32-bit targets
     (`wasm32`, `i686`, `armv7`).
   - Fix: replace with `tall.height = 1 << 20` and
     `Block { y: 1 << 19, ..block }`. With this test's stride of 96,
     `((1 << 19) + PAD) * 96` (~50 MiB) fits well within 32-bit `usize` while
     far exceeding `tall.data.len()`, so `oy * plane.stride` in
     `kodecs-h264/src/decode/mc.rs:432` never overflows under either checked or
     wrapping arithmetic and execution genuinely reaches the `within` bounds
     check in `apply`.

3. **Remaining SIMD-vs-scalar unit test gaps**
   (`kodecs-h264/src/decode/deblock/test.rs:89-111`;
   `kodecs-h264/src/decode/slice/inter.rs:936-942`):
   - Add a direct `transpose::interleave` SIMD-vs-scalar test in
     `decode/deblock/test.rs` alongside `to_lanes`/`to_lines`.
   - Extend `weighted_samples_match_the_equations`
     (`decode/slice/inter.rs:936-942`) to exercise `weight2::<4>` and
     `weight2::<2>` in addition to `weight2::<16>` and `weight2::<8>`.

Verification:
- Run `nix develop --command just ci` (including Verus `just verify` and H.264
  conformance) and confirm
  `RUSTFLAGS="-D warnings" cargo check -p kodecs-h264 --target wasm32-unknown-unknown --lib --tests --locked`
  succeeds cleanly.

## Hosts

- linux - `just ci` and Verus `just verify` run on Linux

## Related

- [Expand wasm32-unknown-unknown and FFI-stub compile gates in just/gate.just](/quest/m1/wasm32-and-cross-target-compile-gates.md) - locks the `wasm32` `--tests` check into `just check`
- [Port kodecs-h264 CABAC and motion compensation to native Rattle](/quest/m2/kodecs-h264-cabac-mc-rattle.md) - later replaces handwritten `unsafe` MC kernels with Rattle
- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - later replaces remaining transform/deblock/encoder SIMD kernels
