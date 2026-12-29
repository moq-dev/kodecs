# [M] Port kodecs-h264 intra prediction and deblocking to native Rattle

## Goal

Port H.264 intra prediction (`decode/intra.rs`) and the deblocking filter
(`decode/deblock.rs`, `decode/deblock/strength.rs`) to proven native Rattle
(`#![total]`, `#![never_panics]`, zero `unsafe` in `.rt`), retiring the
handwritten `unsafe` SIMD transpose helpers in `decode/deblock.rs` while
preserving bit-exact 99/99 ITU-T H.264.1 conformance, encoder reconstruction
parity, and `internals` kernel benchmarks.

Non-goals: porting `encode/intra.rs` (stays with
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md), which builds on
`encode/kernels.rs`), touching `syntax/*` or `decode/transform*` (in flight in
[syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)),
or retiring Verus proofs (handled in
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md)).

## Plan

Split out 2026-12-28 (`/quest-plan` parallelism audit) from the former
monolithic `decoder-core.md`: `decode/intra.rs` (~350 LOC) and
`decode/deblock{,/strength}.rs` (~1,220 LOC) are pure pixel-and-filter kernels
behind `#[cfg(feature = "decode")]` (which already enables `dpb` and mounts
`modules.rs` on `main`), have zero Verus code, zero `BitReader`/`syntax`
struct dependencies, and zero Rust file overlap with
[syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md),
so this quest runs in parallel immediately and feeds both the decoder and
encoder.

- **Rattle intra prediction core (`kodecs-h264/src/intra.rt`)**:
  - Port 8-bit 4:2:0 `pred4x4` (8.3.1.2), `pred8x8` (8.3.2.2), `pred16x16`
    (8.3.3), `pred_chroma` (8.3.4), `Edges::block`, and `predicted4x4` into
    `#![total]` / `#![never_panics]` `.rt` modules with bounds/availability
    proofs and scalar/differential cases.
  - Keep `kodecs-h264/src/decode/intra.rs` as a thin `#[forbid(unsafe_code)]`
    Rust wrapper preserving `Edges`, `predicted4x4`, `pred4x4`, `pred8x8`,
    `pred16x16`, and `pred_chroma` for `decode/slice.rs`, `encode/intra.rs`,
    `encode/macroblock.rs`, and `internals.rs`.
- **Rattle deblocking core (`kodecs-h264/src/deblock.rt`,
  `deblock_strength.rt`)**:
  - Port boundary strength derivation (`strengths`, 8.7.2.1) and luma/chroma
    strong/weak edge filtering (8.7.2) into `#![total]` / `#![never_panics]`
    `.rt` modules with vectorized targets (`targets = ["host", "asan",
    "wasm32", "armv7", "simd"]`) and scalar differential twins, retiring the
    handwritten `unsafe` SIMD transpose code in `decode/deblock.rs` so
    `decode/deblock.rs` and `decode/deblock/strength.rs` become
    `#[forbid(unsafe_code)]` wrappers preserving `deblock::row` and
    `deblock::Edge` (used by `internals.rs`).
  - Mirror `ALPHA`, `BETA`, `TC0`, and `chroma_qp` into `.rt` with
    differential tests against `decode/tables.rs`; remove or `#[cfg(test)]`-gate
    `ALPHA`/`BETA`/`TC0` in `decode/tables.rs` so `clippy -D warnings` stays
    clean, while leaving `chroma_qp` and all other `decode/tables.rs` entries
    intact for remaining Rust callers.
- **Clean-room & wiring**:
  - Follow the clean-room rule in `AGENTS.md` (ITU-T H.264 spec, papers,
    OpenH264/edge264 only; never read copyleft codec source).
  - Register the new modules additively in `kodecs-h264/src/main.rt`,
    `kodecs-h264/snek.toml`, and `kodecs-h264/src/decode/cases.rs`, and commit
    refreshed `kodecs-h264/mir/` records from `just rattle-prove`.
- **Verify**:
  - Run `just rattle-prove` on Linux, unit tests (`intra/test.rs`,
    `deblock/test.rs`, `deblock/strength/test.rs`), SSE2/AVX2/NEON-vs-scalar
    checks, 99/99 ITU-T H.264.1 conformance in debug, release, ASan, and
    `wasm32`, `just reference`, `just compression`, `nix develop --command just
    ci`, and offline `cargo package` without `snek`.

## Hosts

- linux - run Rattle proofs, conformance, reference, compression, sanitizer,
  and `just ci` checks here.

## Related

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - parallel Wave 1 sibling
- [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md) - parallel Wave 1 sibling
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - consumes `intra` and `deblock`
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - consumes `intra` and `deblock`
