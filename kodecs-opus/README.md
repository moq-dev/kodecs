# kodecs-opus

Opus in safe Rust, ported from scalar [libopus](https://github.com/xiph/opus) 1.6.1.
`Decoder` handles mono, stereo, and multistream audio through `Mapping`, and `Encoder`
encodes mono and stereo. The `packet` helpers read frame sizes and duration without
decoding. The crate forbids `unsafe` and builds without a C toolchain, as when
cross-compiling [moq-audio](https://crates.io/crates/moq-audio)'s language bindings.

The port covers libopus's non-ML core: the 1.5 and 1.6 neural features (DRED, Deep PLC,
OSCE, and bandwidth extension) stay out. The encoder runs at libopus's default complexity
with variable bitrate, as `Encoder`'s settings expose.

[`kodecs-opus-harness`](../kodecs-opus-harness) checks decoding and encoding against scalar
C libopus 1.6.1 bit for bit, including RFC 8251's vectors, packet loss, and differential
fuzzing.

The `ent-dump` feature prints the encoder's range coder calls, tonality analysis, and CELT
prefilter state to stderr, for finding where an encode diverges from C libopus.
