# [S] Fix kodecs-h264 SIMD cfg guards, big-endian NEON, AVX2 helper attrs, and 32-bit test shift

## Goal

Keep `kodecs-h264` compiling cleanly and producing bit-exact output across
no-SSE2 `x86_64`, big-endian `aarch64_be`, unoptimized/instrumented AVX2
builds, and 32-bit test targets (`wasm32`, `i686`, `armv7`), with direct
SIMD-vs-scalar unit tests covering every handwritten SIMD path.

Non-goals: adding new SIMD instruction sets (AVX-512, SVE, or `wasm32`
`simd128`), rewriting motion compensation or transforms ahead of their native
Rattle ports, or expanding Verus proofs beyond the existing `AGENTS.md` surface.

## Plan

Verified defects on `origin/main`:

1. **Compile-time `#[cfg]` mismatch on `x86_64` without `sse2`**
   (`kodecs-h264/src/decode/mc.rs:7-10, 888-898, 932`;
   `kodecs-h264/src/decode/mc/kernels.rs:457`):
   - `pub(super) mod simd` is gated on
     `all(target_arch = "x86_64", target_feature = "sse2")`, whereas
     `Kernels::new` gates `Set::Intrinsics` on `target_arch = "x86_64"` and
     `Set::Asm` on `all(target_arch = "x86_64", target_os = "linux")` while
     unconditionally indexing `simd::LUMA` for 4- and 8-wide blocks.
   - Building `kodecs-h264` for `x86_64` with `-C target-feature=-sse2` fails
     with an unresolved `simd` module instead of falling back to `Set::Portable`.
   - Fix: align the `x86_64` gates in `Kernels::new` (`mc.rs:888, 893`),
     `Kernels::chroma` (`mc.rs:932-938`), `mc::kernels::intrinsics`
     (`mc/kernels.rs:457`), and `mc::kernels::asm` (`mc/kernels.rs:671`) to
     `all(target_arch = "x86_64", target_feature = "sse2")` (and
     `all(target_arch = "x86_64", target_feature = "sse2", target_os = "linux")`
     for `Set::Asm` / `pub mod asm`), matching `mod simd`.

2. **Missing `#[target_feature(enable = "avx2")]` on `__m256i` helpers**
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

3. **Big-endian `aarch64_be` lane reversal across all five NEON modules**
   (`kodecs-h264/src/decode/mc.rs:8, 884, 932`;
   `kodecs-h264/src/decode/transform.rs:115, 138, 160, 213, 221, 319, 327, 338, 401`;
   `kodecs-h264/src/decode/deblock.rs:562, 582, 598, 606, 616`;
   `kodecs-h264/src/decode/deblock/strength.rs:229, 237, 248, 308`;
   `kodecs-h264/src/decode/slice/inter.rs:809`;
   `kodecs-h264/src/encode/kernels.rs:137, 147, 170, 183, 207, 472`):
   - Every NEON module packs bytes via `u64::from_le_bytes` / `u32::from_le_bytes`
     / `u16::from_le_bytes` into `vcreate_u8` / `vcreate_s16` / `vcreate_u16`
     (and extracts via `vget_lane_u64` + `to_le_bytes`, plus the little-endian
     bitmask `vcreate_u8(0x8040_2010_0804_0201)` in `strength.rs:344`).
   - On `aarch64_be` (`target_arch = "aarch64"`, `target_feature = "neon"`,
     `target_endian = "big"`), `vcreate_u8` maps the MSB to lane 0, silently
     reversing every 8-byte lane group and corrupting decoded pixels, motion
     vectors, and encoder SATD/quantization.
   - Fix: add `target_endian = "little"` to every `aarch64`+`neon` `#[cfg]`
     gate so big-endian AArch64 cleanly falls back to the endian-safe portable
     and scalar paths.

4. **32-bit compile-time shift overflow & remaining SIMD-vs-scalar test gaps**
   (`kodecs-h264/src/decode/mc/tests.rs:57-59`;
   `kodecs-h264/src/decode/deblock/test.rs:89-111`;
   `kodecs-h264/src/decode/slice/inter.rs:936-942`):
   - `mc/tests.rs:57-59` assigns `tall.height = 1 << 40` and `Block { y: 1 << 39, ..block }`
     on `usize`, which fails to compile with `arithmetic_overflow` on 32-bit
     targets (`wasm32`, `i686`, `armv7`). Replace with
     `1usize << (usize::BITS - 2)` and `1usize << (usize::BITS - 3)` so the same
     overflow/short-plane invariant runs on both 32-bit and 64-bit targets.
   - Add a direct `transpose::interleave` SIMD-vs-scalar test in
     `decode/deblock/test.rs` alongside `to_lanes`/`to_lines`, and extend
     `weighted_samples_match_the_equations` (`decode/slice/inter.rs:936-942`) to
     exercise `weight2::<4>` and `weight2::<2>` in addition to `weight2::<16>`
     and `weight2::<8>`.

Verification:
- Run `nix develop --command just ci` (including Verus `just verify` and H.264
  conformance) and confirm `cargo check -p kodecs-h264 --target wasm32-unknown-unknown --lib --tests --locked`
  and `RUSTFLAGS="-C target-feature=-sse2" cargo check -p kodecs-h264 --lib --locked`
  (without `-D warnings`, as rust-lang/rust#116344 warns on `-sse2` for
  `x86_64-unknown-linux-gnu`) both compile cleanly on x86-64 Linux.

## Hosts

- linux - `just ci` and Verus `just verify` run on Linux

## Related

- [Expand wasm32-unknown-unknown, simd128, and FFI-stub compile gates in just/gate.just](/quest/m1/wasm32-and-cross-target-compile-gates.md) - locks the `wasm32` `--tests` check into `just check`
- [Port kodecs-h264 CABAC and motion compensation to native Rattle](/quest/m2/kodecs-h264-cabac-mc-rattle.md) - later replaces handwritten `unsafe` MC kernels with Rattle
- [Port remaining kodecs-h264 syntax, decoder, and encoder to native Rattle](/quest/m2/rattle-port/kodecs-h264.md) - later replaces remaining transform/deblock/encoder SIMD kernels
