# kodecs-opus

Opus decoding in safe Rust, ported from scalar [libopus](https://github.com/xiph/opus)
1.6.1. `Decoder` handles mono, stereo, and multistream audio through `Mapping`.
The `packet` helpers read frame sizes and duration without decoding.

`Encoder` encodes mono and stereo using libopus 1.3.1 transpiled by c2rust. Both
parts build without a C toolchain when cross-compiling
[moq-audio](https://crates.io/crates/moq-audio)'s language bindings.

[`kodecs-opus-harness`](../kodecs-opus-harness) checks decoding against scalar C
libopus 1.6.1, including RFC 8251's vectors, packet loss, and differential fuzzing.
It checks encoding against C libopus 1.3.1.

## Transpiled encoder

The encoder was vendored from [`unsafe-libopus`](https://github.com/DCNick3/unsafe-libopus)
0.2.0 ([`3187faf`](https://github.com/DCNick3/unsafe-libopus/commit/3187faf19e11ad32916d1d850e93f2cb5134ec46)).

- Ties round to even in `float2int`, as libopus's `lrintf` does. unsafe-libopus validated
  against a C build patched to round them up, so its SILK and hybrid encodes diverged from
  stock libopus 1.3.1 within a few frames. The Rust encoder matches it packet for packet.
- c2rust turned libopus's `OPUS_COPY`/`OPUS_MOVE` type check into pointer subtraction
  across allocations, which is undefined behavior even when multiplied by zero.
  The Rust copies omit that check and use the original byte counts.
- The transpiled code and its C API stay private behind `Encoder`.
