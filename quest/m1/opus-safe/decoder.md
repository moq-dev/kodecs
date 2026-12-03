# [M] Switch kodecs-opus decoding to the safe libopus 1.6.1 port

## Goal

`kodecs-opus`'s `Decoder`, `Mapping`, and `packet` public API run entirely on
the new `#![forbid(unsafe_code)]` libopus 1.6.1 port (hybrid transitions,
single-stream and multistream float decode, DTX, PLC, gain, reset, and packet
helpers), passing all 12 RFC 8251 test vectors under `opus_compare`, matching
scalar C libopus 1.6.1 bit for bit on every harness stream and loss pattern,
and surviving differential fuzzing against C libopus 1.6.1. Dead c2rust
decoder-only modules are deleted, leaving only what the c2rust 1.3.1 encoder
still needs until [encoder](/quest/m1/opus-safe/encoder.md) finishes.

## Plan

- Port libopus 1.6.1's top-level Opus decoder and multistream decoder
  (`src/opus_decoder.c`, `src/opus_multistream_decoder.c`,
  `src/opus_multistream.c`, `src/opus.c` soft-clipping, DTX 1-byte packet
  handling, and redundancy/hybrid switching) using owned `SilkDecoder` and
  `CeltDecoder` fields instead of byte-offset allocations. Hybrid redundancy
  shrinks the CELT layer's length, so give the safe CELT decoder a range decoder
  over `len - redundancy_bytes`, as libopus shrinks `dec.storage`.
- Wire `kodecs_opus::Decoder`, `kodecs_opus::Mapping`, and
  `kodecs_opus::packet` to the safe 1.6.1 implementation without changing the
  public API.
- Update [`kodecs-opus-harness`](/kodecs-opus-harness/README.md):
  - Switch `tests/decode.rs`, `tests/vectors.rs`, decoder benches, and the
    `opus_decode` differential fuzz target to check `kodecs-opus` bit-exact
    against C libopus 1.6.1 (encode tests stay against C 1.3.1 until
    [encoder](/quest/m1/opus-safe/encoder.md) lands).
  - Split `examples/report.rs` so decode compares against C 1.6.1 while
    encode compares against C 1.3.1 during this transitional stage.
- Run `opus_decode` differential fuzzing against C 1.6.1 and record the run
  and swole benchmark comparison against C 1.6.1 in the PR body.
- Delete c2rust decoder-only files no longer referenced by the c2rust 1.3.1
  encoder, and delete the entire temporary `#[doc(hidden)]` staging module
  introduced with the shared core and extended by the CELT port and
  [decoder-silk](/quest/m1/opus-safe/decoder-silk.md).
- Update user-facing docs (`kodecs-opus/src/lib.rs`, `kodecs-opus/README.md`,
  and `kodecs-opus/Cargo.toml`'s description) to accurately state that
  decoding uses the safe Rust libopus 1.6.1 port while encoding still uses
  c2rust libopus 1.3.1.

Public API: removes the temporary `#[doc(hidden)]` decoder staging hooks (no
stable API change; `Decoder`, `Mapping`, `Error`, and `packet` are unchanged,
and decode output advances from libopus 1.3.1 to wire-compatible libopus
1.6.1). Wire: none.

## Required

- [Port the libopus 1.6.1 SILK decoder to safe Rust](/quest/m1/opus-safe/decoder-silk.md) - safe SILK 1.6.1 decode, resampler, PLC, and CNG
