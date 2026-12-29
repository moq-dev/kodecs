# [M] Port kodecs-h264 syntax writer, POC tracker, and CAVLC writer to native Rattle

## Goal

Port the remaining `kodecs-h264/src/syntax/` modules (`syntax/write.rs`,
`syntax/poc.rs`) and the encoder's CAVLC and row-assembly writers
(`encode/cavlc.rs`, `encode/slice.rs`) to proven native Rattle (`#![total]`,
`#![never_panics]`, zero `unsafe` in `.rt`), completing the native Rattle port
of `syntax/` (including `--no-default-features` syntax-only builds) while
preserving public builder/POC APIs, `internals` CAVLC benchmarks, and
1..N-thread encoder byte identity.

Non-goals: porting `encode/cabac.rs` (handled in
[encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md));
porting `encode/bits.rs`, `encode/rate.rs`, `encode/macroblock*`,
`encode/mod.rs`, `encode/halves.rs`, or `encode/scroll.rs` (kept in
`#[forbid(unsafe_code)]` Rust as untrusted heuristics, while reconstruction and
remaining `unsafe` SIMD kernels are handled in
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)); changing public
`SpsBuilder`, `PpsBuilder`, `SliceHeaderBuilder`, `PocTracker`, or
`au_boundary` signatures.

## Plan

Split out 2026-12-28 (`/quest-plan` parallelism audit) from the former
monolithic `encoder.md` (and capturing `syntax/poc.rs`, which landed after the
Dec 26 split and is not ported by `syntax-and-transforms.md`): none of
`syntax/write.rs` (~950 prod LOC), `syntax/poc.rs` (~450 LOC),
`encode/cavlc.rs` (~225 LOC), or `encode/slice.rs` (~195 LOC) depends on
`decode/slice*` or `decode/decoder.rs`. Once `syntax-and-transforms.md` lands
its `--no-default-features` Rattle wiring and graduated `Sps`/`Pps`/`SliceHeader`
`.rt` types, this quest runs in parallel with
[decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md).

- **Rattle syntax writer and POC cores (`kodecs-h264/src/write.rt`,
  `kodecs-h264/src/poc.rt`)**:
  - Port `syntax/write.rs` (`BitWriter`, Annex-B/RBSP `0x00 0x00 0x03` escaping,
    SPS/VUI/HRD/PPS/scaling/slice-header emission, `nal()`, `slice_bits()`)
    directly over the graduated Rattle `Sps`, `Pps`, `SliceHeader`, `Vui`, and
    `Scaling` types from `syntax-and-transforms.md`. Keep `syntax/write.rs` as
    a thin `#[forbid(unsafe_code)]` Rust wrapper preserving `BitWriter`,
    `SpsBuilder`, `PpsBuilder`, and `SliceHeaderBuilder` under
    `--no-default-features` as well as full feature sets.
  - Port `syntax/poc.rs` (`au_boundary`, `PictureId`, `PocOutput`, `PocTracker`,
    `PocUpdate` for POC types 0, 1, and 2 including MMCO5 resets) into
    `#![total]` / `#![never_panics]` `.rt` behind a thin `#[forbid(unsafe_code)]`
    wrapper preserving exact public signatures for `decode/decoder.rs` and
    `kodecs-vaapi`.
- **Rattle CAVLC and slice-row writers (`kodecs-h264/src/encode_cavlc.rt`,
  `kodecs-h264/src/encode_slice.rt`)**:
  - Port `encode/cavlc.rs` (`residual_block`, `write`, `residual` over
    `BitWriter` in `write.rt`) and `encode/slice.rs` (`RowBits` CAVLC skip-run /
    `I_PCM` splicing and `Slice::Cavlc` finalization) into `#![total]` /
    `#![never_panics]` `.rt` modules.
  - Keep `encode/slice.rs`'s `Row` and `Slice` Rust wrapper enums dispatching
    to `encode::cabac` (`RowBins`, `Writer`, `States`, `zero_words`) cleanly
    regardless of whether
    [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md)
    landed before or after (zero Rust file overlap).
  - Clean up or `#[cfg(test)]`-gate CAVLC tables in `decode/tables.rs`
    (`COEFF_TOKEN`, `RUN_BEFORE`, `TOTAL_ZEROS`, `TOTAL_ZEROS_DC`, `CBP_INTER`,
    `CBP_INTRA`) only if `decode/cavlc.rs` and `decode/macroblock.rs` no longer
    read them; otherwise leave `decode/tables.rs` intact for
    [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md).
- **Clean-room & verify**:
  - Follow the clean-room rule in `AGENTS.md`.
  - Run `just rattle-prove` on Linux, commit refreshed `kodecs-h264/mir/`
    records, add permanent differential cases, and verify syntax-only
    (`--no-default-features`) and `wasm32-unknown-unknown` builds, `syntax`,
    `encode/cavlc/test.rs`, `encode/slice/test.rs`, `encode/test.rs`,
    `kodecs-vaapi` POC callers, `just reference`, `just compression`, `nix
    develop --command just ci`, and offline `cargo package` without `snek`.

## Hosts

- linux - run Rattle proofs, syntax/encoder tests, `wasm32` checks, and
  `just ci` here.

## Required

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - removes the `dpb` feature gate on Rattle modules for `--no-default-features` syntax builds and graduates the Rattle `Sps`, `Pps`, and `SliceHeader` types

## Related

- [decoder entropy and macroblock](/quest/m2/rattle-port/kodecs-h264/decoder-entropy-and-mb.md) - parallel Wave 2 sibling; shares CAVLC tables in `decode/tables.rs`
- [encoder CABAC emitter](/quest/m2/rattle-port/kodecs-h264/encoder-cabac-and-rate.md) - parallel sibling providing `encode/cabac.rs` used by `encode/slice.rs`
- [decoder core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - `decode/decoder.rs` calls `PocTracker` via its stable public API
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - Wave 3 consumer of `syntax/write`, `encode/cavlc`, and `encode/slice`
