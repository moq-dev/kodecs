# [S] Port kodecs-h264 encoder CABAC emitter to native Rattle

## Goal

Port the H.264 encoder's conformance-critical CABAC emitter
(`encode/cabac.rs`) to proven native Rattle (`#![total]`, `#![never_panics]`,
zero `unsafe` in `.rt`), preserving Main/CABAC 1..N-thread byte identity and
`just compression` parity while keeping `f64` entropy bit-cost estimation
(`encode/bits.rs`) and frame-level rate control (`encode/rate.rs`) as untrusted
`#[forbid(unsafe_code)]` Rust heuristics.

Non-goals: porting `encode/bits.rs` or `encode/rate.rs` (kept in
`#[forbid(unsafe_code)]` Rust per the 2026-12-28 untrusted-heuristic +
verified-emitter decision); porting `syntax/write.rs`, `encode/cavlc.rs`, or
`encode/slice.rs` (handled in
[syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md));
porting encoder reconstruction and remaining `unsafe` SIMD kernels (handled in
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)); or changing
`encode/rows.rs` or the public `encode::Rate` API.

## Plan

Split out 2026-12-28 (`/quest-plan` parallelism audit) and refined 2026-12-28
(maintainer, `/quest-plan` Rattle feature audit):

- ✅ **Keep `encode/bits.rs` and `encode/rate.rs` in tested-only
  `#[forbid(unsafe_code)]` Rust** (`examples/zlib` untrusted-heuristic +
  verified-emitter pattern — `encode/cabac.rs` proves macroblock syntax
  validity, `MAX_MB_BITS`/`Error::Range` cutoff detection, and `cabac_zero_word`
  padding, while `encode/bits.rs` is pure RDO estimation and `encode/rate.rs`
  enforces H.264 A.3.1 `MinCR` access-unit size caps via `Control::room` /
  `au_bits` retries in `encode/mod.rs` — keep `rate.rs`'s cap tests as a
  named tested-only level-conformance boundary in `kodecs-h264/README.md`)
  (rejected: porting `f64` rate control and bit-cost heuristics into `.rt`).

`encode/cabac.rs` (~770 LOC) lives under `#[cfg(feature = "encode")]` (which
already enables `decode` -> `dpb` and mounts `modules.rs` on `main`), has zero
Verus code, zero dependency on `syntax/*` parsing structs, and zero Rust file
overlap with
[syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md)
or
[intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md),
so this quest runs in parallel immediately.

- **Rattle CABAC encoder core (`kodecs-h264/src/encode_cabac.rt`)**:
  - Port `States` (9.3.1.1 context initialization, 9.3.4.2 LPS/MPS transitions,
    renormalization, and `count`), `Neighbour` (9.3.3.1.1 context derivation),
    `RowBins` (7.3.5 macroblock-layer binarization and `I_PCM` bit/bin cutoff),
    `Writer` (9.3.4 binary arithmetic coder, carry-propagating byte drain,
    `flush`, and `zero_words` per 7.4.2.10/9.3.4.6) into `#![total]` /
    `#![never_panics]` `.rt` modules with proofs and permanent differential
    cases.
  - Share proven CABAC transition/LPS tables with `src/states.rt` (verifying
    any new encoder-side static context tables with `native.Bool.eq_of_all_below`)
    and scope proof tactics via `encode_cabac-default_tactic` instead of
    growing the crate-wide `default_tactic`.
  - Keep `Writer::new(header: BitWriter, p, qp)`'s 4-line `cabac_alignment_one_bit`
    byte alignment and `header.into_bytes()` conversion in the thin
    `#[forbid(unsafe_code)]` Rust shell (`encode/cabac.rs`) so the Rattle core
    accepts plain header bytes and does not touch `syntax/write.rs`.
  - Keep `States::entropy`'s `f64` bit-cost helper (used only by untrusted
    `encode/bits.rs` RDO) in the `#[forbid(unsafe_code)]` Rust shell rather
    than duplicating `powf`/`log2` tables inside `.rt`.
  - Pass macroblock fields from `&Mb` into `encode_cabac.rt` by borrowed slices
    / flat parameters in the thin Rust wrapper (avoiding per-MB copies and
    preserving `encode/cabac.rs`'s crate-internal API for `encode/slice.rs`,
    `encode/macroblock.rs`, and `encode/cabac/test.rs`), so later Rattle
    encoder modules call `encode_cabac.rt` directly.
  - Leave `decode/tables.rs` intact (`decode/cabac.rs` and
    `encode/cabac/test.rs` still read `CABAC_INIT`, `RANGE_LPS`, `TRANS_LPS`,
    and `TRANS_MPS`), keeping `encode/cabac/test.rs`'s exact table-parity
    assertions.
- **Clean-room & wiring**:
  - Follow the clean-room rule in `AGENTS.md` (ITU-T H.264 spec, papers,
    OpenH264/edge264 only; never read copyleft codec source).
  - Register new modules additively in `kodecs-h264/src/main.rt`,
    `kodecs-h264/snek.toml`, and `kodecs-h264/src/decode/cases.rs`, and commit
    refreshed `kodecs-h264/mir/` records from `just rattle-prove`.
- **Verify**:
  - Run `just rattle-prove` on Linux, `encode/cabac/test.rs`, `encode/test.rs`
    (covering Main/CABAC 1..N-thread byte identity), 99/99 conformance,
    `just reference`, `just compression` BD-rate and speed,
    `nix develop --command just ci`, and offline `cargo package` without
    `snek`.

## Hosts

- linux - run Rattle proofs, encoder tests, compression, reference, and
  `just ci` here.

## Related

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - parallel Wave 1 sibling
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md) - parallel Wave 1 sibling
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md) - `encode/slice.rs` dispatches to `encode/cabac.rs` via its stable Rust wrapper
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - Wave 3 encoder reconstruction and SIMD integration
- [proof hygiene and table reflection](/quest/m2/rattle-advanced-features/proof-hygiene-and-table-reflection.md) - `PREFIX-default_tactic` and `eq_of_all_below` conventions
