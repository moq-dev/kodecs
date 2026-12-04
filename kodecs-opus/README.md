# kodecs-opus

Opus in safe Rust, ported from scalar [libopus](https://github.com/xiph/opus) 1.6.1.
`Decoder` handles mono, stereo, and multistream audio through `Mapping`, and `Encoder`
encodes mono and stereo. The `packet` helpers read frame sizes and duration without
decoding. It builds without a C toolchain, as when cross-compiling
[moq-audio](https://crates.io/crates/moq-audio)'s language bindings.

Every codec module forbids `unsafe`. The hottest loops (SILK's delayed-decision quantizer and
LPC analysis filter, and the pitch correlation and PVQ search) are written so LLVM can
vectorize them, and on x86-64 CPUs with AVX2 the same safe code runs a second time compiled
for AVX2, which takes the crate's one `unsafe` call. Integer arithmetic and Rust's unfused,
unreordered floating point give the same result at any width, so both builds match scalar
libopus bit for bit.

The port covers libopus's non-ML core: the 1.5 and 1.6 neural features (DRED, Deep PLC,
OSCE, and bandwidth extension) stay out. The encoder runs at libopus's default complexity
with variable bitrate, as `Encoder`'s settings expose.

[`kodecs-opus-harness`](../kodecs-opus-harness) checks decoding and encoding against scalar
C libopus 1.6.1 bit for bit, including RFC 8251's vectors, packet loss, and differential
fuzzing.

The `ent-dump` feature prints the encoder's range coder calls, tonality analysis, and CELT
prefilter state to stderr, for finding where an encode diverges from C libopus.

## Upstream

The port moves only with a libopus release, since the harness checks it against one. On
2026-12-04, 1.6.1 was still the latest release, with about 120 commits on `main` after
[`v1.6.1`](https://github.com/xiph/opus/releases/tag/v1.6.1) and no published advisories
in xiph/opus. Most of those commits are to DRED, OSCE, QEXT, or platform kernels, which
this port leaves out. About fifteen touch the float core it ports (`celt_sin`, SILK PLC
and stereo, PLC decay, frame size checks, DTX mode switching), and are ported with the
next release.
