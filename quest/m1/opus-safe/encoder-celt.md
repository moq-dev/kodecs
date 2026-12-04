# [L] Port the libopus 1.6.1 CELT encoder to safe Rust

## Goal

`kodecs-opus`'s `#![forbid(unsafe_code)]` libopus 1.6.1 module tree includes a
complete, idiomatic safe-Rust port of libopus 1.6.1's float CELT encoder.
Verified in `kodecs-opus` tests over single-frame CELT durations (2.5, 5, 10,
and 20 ms, mono and stereo, VBR and CBR), its encoded packets round-trip
cleanly through `kodecs_opus::Decoder` (already bit-exact to C libopus 1.6.1)
within target bitrate and high audio quality (SNR against input PCM), and its
internal DSP sub-stages match the C 1.6.1 reference logic. Byte-exact
packet-for-packet parity against C libopus 1.6.1's top-level
`opus_encode_float` (which depends on `opus_encoder.c` preprocessing, tonality
analysis, and multi-frame repacketization such as `celt-40ms`) is verified in
[encoder](/quest/m1/opus-safe/encoder.md).

## Plan

- Port libopus 1.6.1's non-ML float CELT encode path (`celt/celt_encoder.c`
  and the encode paths of `celt/bands.c`, `celt/cwrs.c`, `celt/laplace.c`,
  `celt/mdct.c`, `celt/pitch.c`, `celt/quant_bands.c`, `celt/rate.c`,
  `celt/vq.c`, `celt/celt_lpc.c`), reusing the range encoder, tables, FFT/MDCT,
  and shared helpers already in the safe 1.6.1 module tree.
- Include `ent-dump` instrumentation for the CELT prefilter state and range
  encoder (gated behind `#[cfg(feature = "ent-dump")]`) so
  [encoder](/quest/m1/opus-safe/encoder.md) preserves the full documented
  trace when deleting the c2rust encoder.
- Use owned structs and stack scratch buffers (no per-frame heap allocations)
  and preserve scalar C 1.6.1 float evaluation order and `lrintf`
  round-to-nearest-even semantics so [encoder](/quest/m1/opus-safe/encoder.md)
  can match C 1.6.1 packet for packet once wired to `opus_encoder.c` and
  `analysis.c`.
- Verify inside `kodecs-opus` unit tests:
  - Round-trip single-frame CELT packets (2.5, 5, 10, 20 ms; mono and stereo;
    bandlimited tones and noise; CBR and VBR) through `kodecs_opus::Decoder`
    and check decoded SNR, frame duration, and byte budget.
  - Unit-test CELT encode leaves (PVQ, coarse/fine energy quantization,
    transient detection, pitch/prefilter, stereo folding) directly.
  - Defer top-level `opus_encode_float` checks (DC rejection, delay buffer,
    default-complexity tonality analysis, bandwidth/bitrate split, and
    multi-frame repacketization like `celt-40ms`) to
    [encoder](/quest/m1/opus-safe/encoder.md).

Public API: none. Wire: none.
