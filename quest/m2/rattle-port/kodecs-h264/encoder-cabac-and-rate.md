# [M] Port kodecs-h264 encoder CABAC, bit-cost, and rate control to native Rattle

## Goal

Port the H.264 encoder's CABAC coder (`encode/cabac.rs`), entropy bit-cost
estimator (`encode/bits.rs`), and frame-level rate controller (`encode/rate.rs`)
to proven native Rattle (`#![total]`, `#![never_panics]`, zero `unsafe` in
`.rt`), preserving Main/CABAC 1..N-thread byte identity, VBR/CBR/Quantizer
rate-control behavior (including the `Rate::Variable` IDR plateau fix), and
`just compression` parity.

Non-goals: porting `syntax/write.rs`, `encode/cavlc.rs`, or `encode/slice.rs`
(handled in
[syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md));
porting `encode/macroblock*`, `encode/mod.rs`, `encode/halves.rs`, or
`encode/scroll.rs` (handled in
[encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md)); changing `encode/rows.rs`
or public `encode::Rate` API.

## Plan

Split out 2026-12-28 (`/quest-plan` parallelism audit) from the former
monolithic `encoder.md`: `encode/cabac.rs` (~770 LOC), `encode/bits.rs`
(~95 LOC), and `encode/rate.rs` (~235 LOC) live under `#[cfg(feature =
"encode")]` (which already enables `decode` -> `dpb` and mounts `modules.rs` on
`main`), have zero Verus code, zero dependency on `syntax/*` parsing structs,
and zero Rust file overlap with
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
  - Keep `Writer::new(header: BitWriter, p, qp)`'s 4-line `cabac_alignment_one_bit`
    byte alignment and `header.into_bytes()` conversion in the thin
    `#[forbid(unsafe_code)]` Rust shell (`encode/cabac.rs`) so the Rattle core
    accepts plain header bytes and does not touch `syntax/write.rs`.
  - Pass macroblock fields from `&Mb` into `encode_cabac.rt` by borrowed slices
    / flat parameters in the thin Rust wrapper (avoiding per-MB copies and
    preserving `encode/cabac.rs`'s crate-internal API for `encode/slice.rs`,
    `encode/macroblock.rs`, and `encode/cabac/test.rs`), so later Rattle
    encoder modules call `encode_cabac.rt` directly.
  - Replace the 64-state `powf`/`log2` calculation in `States::entropy` with
    precomputed `f64` lookup tables in `.rt` (verified against the closed-form
    formula in Rust tests) so `targets = ["host", "asan", "wasm32", "armv7",
    "simd"]` stay deterministic without 64-bit-only libm intrinsics.
  - Leave `decode/tables.rs` intact (`decode/cabac.rs` and
    `encode/cabac/test.rs` still read `CABAC_INIT`, `RANGE_LPS`, `TRANS_LPS`,
    and `TRANS_MPS`), keeping `encode/cabac/test.rs`'s exact table-parity
    assertions.
- **Rattle bit-cost and rate-control cores (`kodecs-h264/src/encode_bits.rt`,
  `kodecs-h264/src/encode_rate.rt`)**:
  - Port `encode/bits.rs` (`Bits::cavlc`, `Bits::cabac`, `Bits::mvd`, `ue`) and
    `encode/rate.rs` (`Control`, `Model`, VBR/CBR/Quantizer QP selection,
    retries, and IDR high-rate scaling from PR `#748`) into `#![total]` /
    `#![never_panics]` `.rt` modules using `MaybeNan<f64>` and precomputed
    52-entry `f64` QP scale tables (`scale(0..=51)`, `idr_scale(0..=51)`)
    verified against the Rust formulas in unit tests.
  - Keep `encode/bits.rs` and `encode/rate.rs` as thin `#[forbid(unsafe_code)]`
    wrappers preserving the public `encode::Rate` enum and crate-internal
    `Bits`/`Control` APIs.
- **Clean-room & wiring**:
  - Follow the clean-room rule in `AGENTS.md` (ITU-T H.264 spec, papers,
    OpenH264/edge264 only; never read copyleft codec source).
  - Register new modules additively in `kodecs-h264/src/main.rt`,
    `kodecs-h264/snek.toml`, and `kodecs-h264/src/decode/cases.rs`, and commit
    refreshed `kodecs-h264/mir/` records from `just rattle-prove`.
- **Verify**:
  - Run `just rattle-prove` on Linux, `encode/cabac/test.rs`, `encode/test.rs`
    (covering Main/CABAC 1..N-thread byte identity and VBR/CBR/Quantizer rate
    control), 99/99 conformance, `just reference`, `just compression` BD-rate
    and speed, `nix develop --command just ci`, and offline `cargo package`
    without `snek`.

## Hosts

- linux - run Rattle proofs, encoder tests, compression, reference, and
  `just ci` checks here.

## Related

- [syntax and transforms](/quest/m2/rattle-port/kodecs-h264/syntax-and-transforms.md) - parallel Wave 1 sibling
- [intra prediction and deblocking](/quest/m2/rattle-port/kodecs-h264/intra-and-deblock.md) - parallel Wave 1 sibling
- [syntax writer and CAVLC](/quest/m2/rattle-port/kodecs-h264/syntax-writer-and-cavlc.md) - `encode/slice.rs` dispatches to `encode/cabac.rs` via its stable Rust wrapper
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - integrates `encode_cabac`, `encode_bits`, and `encode_rate`
