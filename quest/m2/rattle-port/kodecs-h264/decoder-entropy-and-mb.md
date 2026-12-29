# [M] Port kodecs-h264 decoder entropy, macroblock, picture, and state to native Rattle

## Goal

Port the standalone `kodecs-h264` decoder parsing and layout modules
(`decode/cavlc.rs`, `decode/macroblock.rs`, `decode/cabac.rs`,
`decode/picture.rs`, `decode/state.rs`, `decode/sei.rs`, `decode/unescape.rs`)
to proven native Rattle (`#![total]`, `#![never_panics]`, zero `unsafe` in
`.rt`) on top of graduated `rbsp` and `syntax-and-transforms.md`, retiring the
remaining Verus proof surface inside `kodecs-h264/src/` while preserving 99/99
ITU-T H.264.1 conformance and shared `Picture`/`Mbs`/`Mb` types for both
[decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) and
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md).

Non-goals: porting `decode/{slice,slice/cabac,slice/inter}.rs` or `decode/decoder.rs`
(handled in [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md));
removing shared repository Verus machinery in `AGENTS.md`, `justfile`, or
`flake.nix` without maintainer agreement.

## Plan

Split out 2026-12-28 (`/quest-plan` parallelism audit) from the former
monolithic `decoder-core.md`: separating these ~1,960 prod LOC into their own
`[M]` quest isolates the remaining Verus proof retirement (including removing
the `BitReader::wf()` Verus compatibility shim left by
`syntax-and-transforms.md`) and supplies the proven `Picture`, `Format`,
`Motion`, `Mbs`, `SliceParams`, `Mb`, and `Context` cores so
[decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) and
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) can land in parallel in
Wave 3.

- **Rattle entropy, macroblock, SEI, and unescape cores**:
  - Port `decode/cavlc.rs` (9.2 `residual_block`), `decode/macroblock.rs`
    (7.3.5 CAVLC `macroblock_layer`, `Kind`, `Mb`, `Context`, `b_mb_type`,
    `b_sub_mb_type`, `luma_nc`, `chroma_nc`, `raster`), `decode/cabac.rs`
    (9.3.1.1 context init and non-neighbour binarizations built directly on
    `engine.rt`), `decode/sei.rs` (recovery point SEI), and
    `decode/unescape.rs` (incremental RBSP `Unescaper` over `rbsp`) to
    `#![total]` / `#![never_panics]` `.rt` modules with bounds/termination
    proofs and permanent differential cases.
  - Reuse any `CABAC_INIT` table already moved into `.rt` by
    [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
    if landed. Clean up or `#[cfg(test)]`-gate `decode/tables.rs` entries whose
    last Rust caller retires (`CABAC_INIT_8X8`, `LAST_8X8`,
    `SIGNIFICANT_8X8`). For tables that become encoder/test-only once
    `decode/{cavlc,macroblock,cabac}.rs` migrate (`CABAC_INIT`, `COEFF_TOKEN`,
    `RUN_BEFORE`, `TOTAL_ZEROS`, `TOTAL_ZEROS_DC`, `CBP_INTER`, `CBP_INTRA`),
    gate them with `#[cfg(any(test, feature = "encode"))]` (or `#[cfg(test)]` /
    remove if their encoder caller has already migrated) so
    `cargo clippy -p kodecs-h264 --no-default-features --features decode -D warnings`
    stays clean.
- **Rattle picture, plane layout, and MB state cores**:
  - Port `decode/picture.rs` (`Format` validation/sizing within `MAX_MBS` and
    `MAX_FS`, `Picture`, `Motion`, plane padding layout) and `decode/state.rs`
    (`Mbs`, `Neighbour`, `SliceParams`, `neighbour_totals`) to proven `.rt`
    cores behind thin `#[forbid(unsafe_code)]` Rust wrappers preserving the
    crate-internal APIs used by `decode/slice*`, `decode/decoder.rs`,
    `encode/*`, and `internals.rs`.
- **Verus retirement boundary**:
  - Once Rattle proves the CAVLC/macroblock bounds, `Format`/`Picture` sizing,
    and `Plane` padding invariants, retire the remaining Verus annotations in
    `kodecs-h264/src/decode/{cavlc,macroblock,picture,mc}.rs` and remove
    `syntax-and-transforms.md`'s `BitReader::wf()` Verus compatibility shim in
    `syntax/bits.rs` / `verify/`.
  - Keep any cleanup of shared `AGENTS.md`, `justfile`, or `flake.nix` Verus
    infrastructure out of scope until maintainer agreement confirms
    `kodecs-h264` is the last consumer (keep `just verify` passing cleanly or
    record the follow-up decision).
- **Clean-room & verify**:
  - Follow the clean-room rule in `AGENTS.md`.
  - Run `just rattle-prove` on Linux, commit refreshed `kodecs-h264/mir/`
    records, and verify 99/99 ITU-T H.264.1 conformance in debug, release,
    ASan, and `wasm32`, `just reference`, `nix develop --command just ci`, and
    offline `cargo package` without `snek`.

## Hosts

- linux - run Rattle proofs, Verus/CI checks, conformance, reference, and
  sanitizer checks here.

## Required

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - provides graduated `rbsp` reader, syntax types, and the temporary `BitReader::wf()` Verus shim retired here

## Related

- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md) - parallel Wave 2 sibling; shares CAVLC tables in `decode/tables.rs`
- [encoder CABAC and rate control](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md) - shares `CABAC_INIT` table
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - Wave 3 consumer
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - Wave 3 consumer of `Picture`, `Mbs`, `Mb`, and `Context`
