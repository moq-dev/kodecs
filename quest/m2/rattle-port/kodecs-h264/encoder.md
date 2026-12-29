# [M] Port kodecs-h264 encoder reconstruction and remaining SIMD kernels to native Rattle

## Goal

Port the `kodecs-h264` encoder's remaining conformance-critical pixel
reconstruction cores and handwritten `unsafe` SIMD kernels (`encode/intra.rs`,
`encode/transform.rs`, edge-clamped chroma helper, and `encode/kernels.rs`
`across`/`halves`/`sads`) to proven native Rattle behind an untrusted
`#[forbid(unsafe_code)]` Rust heuristic/search and row-parallel threading layer
(following Rattle's `examples/zlib` untrusted-heuristic + verified-emitter
pattern), retiring all remaining handwritten `unsafe` in the encoder while
preserving 1..N-thread byte identity, clean-room compliance, bit-exact
conformance, and `just compression` BD-rate and speed parity.

Non-goals: porting untrusted heuristic search, rate control, macroblock
coordination, or threading modules (`encode/rate.rs`, `encode/bits.rs`,
`encode/scroll.rs`, `encode/halves.rs` search cache, `encode/rows.rs`,
`encode/colour.rs`, and `encode/macroblock.rs` including `Coder::{write, code,
add, pcm}` `I_PCM` fallback dispatch, `encode/macroblock/inter.rs`, and
`encode/mod.rs`) into `.rt` — those stay in tested-only
`#[forbid(unsafe_code)]` Rust proposing candidate `Mb` decisions and invoking
the `I_PCM` fallback on `Error::Range`, while the proven Rattle emitters
(`write.rt`, `encode_cavlc.rt`, `encode_cabac.rt`, `encode_slice.rt`) enforce
`MAX_MB_BITS`/`Error::Range` detection and bitstream validity and the proven
reconstruction kernels perform the pixel math.

## Plan

Decided 2026-12-26 (maintainer, `/quest-plan`), split 2026-12-28
(`/quest-plan` parallelism audit), and refined 2026-12-28 (maintainer,
`/quest-plan` Rattle feature audit):

- ✅ **Adopt Rattle's `examples/zlib` untrusted-heuristic + verified-emitter
  split for the H.264 encoder** (rejected: porting `f64` rate control and ME
  search heuristics into `.rt`; deferring until after PR #801). Because
  [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
  (Wave 1),
  [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)
  (Wave 2),
  [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
  (Wave 1), and
  [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
  (Wave 2) already provide the proven emitter and decoder-shared cores, this
  Wave 3 quest runs in parallel with
  [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md).

- **Port conformance-critical encoder reconstruction and retire all encoder `unsafe` SIMD**:
  - Port `kodecs-h264/src/encode/{intra,transform}.rs` and the remaining
    handwritten `unsafe` SIMD kernels in `kodecs-h264/src/encode/kernels.rs`
    (`Kernels::{across, halves, sads}` — retiring their handwritten `unsafe`
    AVX2/NEON intrinsics with vectorized `.rt` kernels and scalar differential
    twins; reuse `src/rows.rt`'s 6-tap filter where it matches `across`/
    `halves`) to `#![total]` / `#![never_panics]` `.rt` modules with
    `no_more` (zero-alloc) certification in `specs/Allows.antt`,
    `PREFIX-default_tactic` scoping, and `native.Bool.eq_of_all_below` for
    static quantization tables.
  - For `encode/macroblock/inter.rs`'s single call to
    `decode::slice::inter::chroma_padded` (25 lines over already-proven
    `crate::api::chroma` plus edge clamping), implement a proven Rattle
    edge-clamped chroma helper without editing `decode/slice/inter.rs`'s core
    logic; if `decoder-core.md` has not yet landed, narrow
    `decode/slice/inter.rs:708`'s `#[cfg(any(test, feature = "encode"))]` to
    `#[cfg(test)]` so `clippy -D warnings` stays clean.
- **Keep the untrusted heuristic, macroblock coordination, and threading layer in `#[forbid(unsafe_code)]` Rust**:
  - Keep `encode/rate.rs` (including its tested-only A.3.1 `MinCR` level-cap
    enforcement), `encode/bits.rs`, `encode/scroll.rs`,
    `encode/halves.rs` (`OnceLock`/`AtomicUsize`/`Mutex` cache),
    `encode/rows.rs` (`std::thread` row-parallel dispatch),
    `encode/colour.rs` (thin `#[repr(u8)]` public enum wrappers), `Block`
    search helpers, and ME/mode-selection plus `Coder::{write, code, add, pcm}`
    reconstruction/fallback coordination in
    `encode/{macroblock,macroblock/inter,mod}.rs` in tested-only
    `#[forbid(unsafe_code)]` Rust, passing candidate `Mb` decisions into the
    proven Rattle emitters (`write.rt`, `encode_cavlc.rt`, `encode_cabac.rt`,
    `encode_slice.rt`) and proven reconstruction kernels.
  - Verify `#[forbid(unsafe_code)]` holds across every handwritten Rust module
    in `kodecs-h264/src/encode/` once the last `kernels.rs` intrinsics retire,
    and state explicitly in `kodecs-h264/README.md` that `Coder::{write, code,
    add, pcm}` (including `I_PCM` fallback dispatch) and `encode/rate.rs`
    (A.3.1 `MinCR` access-unit caps) remain tested-only Rust rather than
    Rattle-proven.
- **Preserve behavior & finalize shadow retirement**:
  - Preserve deterministic 1..N-thread byte identity and all landed encoder
    capabilities on `main` (half-pel caching, scroll screen-content search,
    Main/CABAC encoding, `Rate::Variable` IDR model, live bitrate retune, and
    complexity ME reuse).
  - If this quest is the final remaining child in
    `quest/m2/rattle-port/kodecs-h264/` (after
    [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) has
    landed), clean up any remaining unused items in `decode/tables.rs`,
    finalize `kodecs-h264/README.md` (clearly documenting the untrusted
    heuristic vs verified emitter/reconstruction boundary), and file the
    upstream `kixel-ai/snek` retirement issue for `rattle/kodecs_h264` and
    `rattle/h264_transform` once unique parity vectors are permanent tests
    here.
- **Verify**:
  - Prove on Linux, commit refreshed `kodecs-h264/mir/` records, verify 99/99
    conformance in debug, release, ASan, and `wasm32`, run `just reference`,
    `just compression` BD-rate and speed on x86-64, ARM64 NEON, and `wasm32`
    `simd128`, run `nix develop --command just ci`, and verify offline
    `cargo package` without `snek`.

## Hosts

- linux - run encoder, compression, conformance, and Rattle proof checks here.

## Required

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md)
- [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md)

## Related

- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - parallel Wave 3 sibling
- [allows-zero-alloc](/quest/m2/rattle-advanced-features/allows-zero-alloc.md) - `no_more` certification for encoder kernels
- [proof hygiene and table reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - `PREFIX-default_tactic` and `eq_of_all_below` conventions
