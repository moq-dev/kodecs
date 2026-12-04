# [M] Switch kodecs-opus encoding to the safe libopus 1.6.1 port and delete c2rust

## Goal

`kodecs-opus`'s `Encoder` (`Application`, `Signal`, bitrate, DTX, `in_dtx`,
lookahead, reset, `encode_float`) runs entirely on the safe libopus 1.6.1 port
and matches scalar C libopus 1.6.1's `opus_encode_float` packet for packet
across every harness setting (including default-complexity tonality analysis,
DC rejection, delay buffering, stereo-width estimation, bandwidth/bitrate
selection, hybrid transitions, DTX, and multi-frame packets such as
`celt-40ms`). All remaining c2rust code (`externs.rs`, `varargs.rs`, old
transpiled `celt/`, `silk/`, `src/`) is deleted, `kodecs-opus` uses workspace
`edition = "2024"` and compiles under `#![forbid(unsafe_code)]`, and
`kodecs-opus-harness` runs entirely against C libopus 1.6.1.

## Plan

- Port libopus 1.6.1's top-level Opus encoder (`src/opus_encoder.c`,
  `src/analysis.c`, `src/mlp.c`, `src/mlp_data.c`, `src/repacketizer.c` for
  multi-frame packets such as `celt-40ms`, DC rejection, delay buffering,
  stereo-width estimation, and hybrid/mode selection). Note that
  `src/analysis.c`'s small tonality MLP (`mlp.c` / `mlp_data.c`, already
  present in libopus 1.3.1) is part of core mode selection, not the libopus
  1.5/1.6 neural features (DRED/Deep PLC/OSCE/BWE) which stay out of scope.
- Wire `kodecs_opus::Encoder` to the safe 1.6.1 implementation with no public
  API changes, re-wire the public `ent-dump` Cargo feature (and its optional
  `hex` dependency) across all three documented traces (range coder, tonality
  analysis, and CELT prefilter state) so `--features ent-dump` keeps working
  without a breaking change, and delete all remaining c2rust files and
  `allow(warnings)` suppressions, including the `dead_code` allowances on the
  safe CELT and range encoders and `safe::celt::encoder`'s
  `quality_matches_the_reference_encoder` test, which compares against the
  c2rust encoder.
- Update `kodecs-opus/Cargo.toml` (description, `edition.workspace = true`,
  drop unused c2rust-only dependencies such as `num-complex` and `num-traits`
  if no longer needed), `kodecs-opus/src/lib.rs`, `kodecs-opus/README.md`, and
  the root `README.md` crate table entry for `kodecs-opus` to describe the
  clean safe Rust port of libopus 1.6.1.
- Update `kodecs-opus-harness` and `/inputs.txt` to move completely to C libopus
  1.6.1:
  - Build `opus_compare` in `kodecs-opus-harness/build.rs` from 1.6.1's
    sources.
  - Re-encode `kodecs-opus-harness/src/stream.rs`'s reference streams with C
    libopus 1.6.1.
  - Remove `Version::V1_3_1` from `kodecs-opus-harness/src/lib.rs`,
    `libopus.rs`, `examples/report.rs`, and the `libopus-1.3.1` build from
    `build.rs` and its tarball from `/inputs.txt`.
  - Verify every decode, encode, and RFC 8251 vector test against C 1.6.1, and
    record swole encode and decode benchmarks against C 1.6.1 in the PR body.

Public API: none (`Encoder`, `Application`, `Signal`, `Error`, and the
`ent-dump` feature are preserved; encoded packets advance from libopus 1.3.1
to wire-compatible libopus 1.6.1). Wire: none.

## Required

- [Port the libopus 1.6.1 SILK encoder to safe Rust](/quest/m1/opus-safe/encoder-silk.md) - safe SILK 1.6.1 encode path
