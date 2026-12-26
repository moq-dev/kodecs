# kodecs-opus

Opus in safe Rust, ported from scalar [libopus](https://github.com/xiph/opus) 1.6.1.
`Decoder` handles mono, stereo, and multistream audio through `Mapping`, and `Encoder`
encodes mono and stereo. The `packet` helpers read frame sizes and duration without
decoding. It builds without a C toolchain, as when cross-compiling
[moq-audio](https://crates.io/crates/moq-audio)'s language bindings.

The decoder matches scalar libopus bit for bit on [12/12 RFC 8251 vectors](https://github.com/moq-dev/kodecs/blob/main/kodecs-opus-harness/tests/vectors.rs).

## Quick start

Round-trip 20 ms of stereo silence at 48 kHz. Choose `Application::Audio` for
mixed content or `Application::Voip` for speech. The encoder takes a channel
count and the decoder takes a channel mapping.

```rust
use kodecs_opus::{Application, Decoder, Encoder, Mapping};

fn main() -> Result<(), kodecs_opus::Error> {
    let mut encoder = Encoder::new(48_000, 2, Application::Audio)?;
    let mut decoder = Decoder::new(48_000, &Mapping::family0(2)?)?;
    let mut packet = [0; 4000];
    let len = encoder.encode(&[0; 960 * 2], &mut packet)?;
    let mut pcm = [0; 5760 * 2];
    let n = decoder.decode(&packet[..len], &mut pcm)?;
    assert_eq!(n, 960);
    let stereo = &pcm[..n * 2];
    assert_eq!(stereo.len(), 1920);
    Ok(())
}
```

Run `cargo run -p kodecs-opus --example roundtrip` in the workspace for
[multi-frame packets, silence and burst loss](https://github.com/moq-dev/kodecs/blob/main/kodecs-opus/examples/roundtrip.rs).

- Decode counts are samples **per channel**. `decode` soft-clips received
  audio before conversion to `i16`. `decode_float` returns unclipped `f32`.
  `set_gain` takes Q7.8 dB, so 256 adds 1 dB.
- Passing `&[]` requests packet loss concealment (PLC) for as much as
  `pcm.len() / channels` holds, capped at 120 ms. Slice to
  `&mut pcm[..expected * channels]` for a known loss in multiples of 2.5 ms.
- For a valid single-stream packet, multiply `packet::samples_per_frame`'s
  value by `packet::frame_sizes(packet)?.len()` to get samples per channel.
  A 4000-byte packet buffer fits many common rates. Use `1276 * 6` bytes
  for the encoder's full multi-frame budget.
- To align a recording, pad the input with silence to cover `encoder.lookahead()?`
  samples per channel, encode complete packets and skip that delay once at the
  start of the decoded audio. Trim the result to the original length.

## Verification and scope

The crate forbids `unsafe`. The hottest loops (SILK's delayed-decision quantizer and LPC
analysis filter, and the pitch correlation and PVQ search) are written so LLVM can vectorize
them for the target's baseline instruction set. Integer arithmetic and Rust's unfused,
unreordered floating point give the same result at any width, so every platform matches scalar
libopus bit for bit.

The port covers libopus's non-ML core: the 1.5 and 1.6 neural features (DRED, Deep PLC,
OSCE, and bandwidth extension) stay out. The encoder runs at libopus's default complexity
with variable bitrate, as `Encoder`'s settings expose.

[`kodecs-opus-harness`](../kodecs-opus-harness) checks decoding and encoding bit for bit against
scalar C libopus 1.6.1, including RFC 8251's vectors, packet loss, and differential fuzzing.

The `internals` feature, which no semver promise covers, names each kernel with fixed input for
the `kernels` swole benchmark.

The encoder departs from 1.6.1 in two places, both worth proposing upstream. When a stereo
packet coding several frames (over 20 ms in hybrid, over 60 ms in SILK) starts the delayed
switch to mono, 1.6.1 forces mono for the rest of the encoder's life, even across a reset,
so a bitrate that drops and recovers never codes stereo again. kodecs-opus lets later packets
choose their channels again, as libopus 1.3.1 did and
[xiph/opus#525](https://github.com/xiph/opus/pull/525) proposes upstream. Its packets match
1.6.1's up to the latch and may differ after it, mostly in channels, though 1.6.1 also stops
measuring stereo width, which can change its mode choice.

And 1.6.1 folds each active frame's mean energy into a decaying peak that detects activity for
DTX and SILK's voice activity, so one frame whose energy is infinite (infinite samples, or
finite ones whose squares overflow, such as `f32::MAX`) leaves the peak infinite, and every
later frame that analysis does not already call active counts as inactive until a reset: quiet
input then goes to DTX for good. kodecs-opus leaves such frames out of the peak. Streams match
1.6.1's until a frame of infinite energy and may differ after it, except CELT-only streams
without DTX, where the peak decides nothing. Both encoders keep a NaN peak until the next
update replaces it.

## Upstream

The port moves only with a libopus release, since the harness checks it against one. On
2026-12-04, 1.6.1 was still the latest release, with about 120 commits on `main` after
[`v1.6.1`](https://github.com/xiph/opus/releases/tag/v1.6.1) and no published advisories
in xiph/opus. Most of those commits are to DRED, OSCE, QEXT, or platform kernels, which
this port leaves out. About fifteen touch the float core it ports (`celt_sin`, SILK PLC
and stereo, PLC decay, frame size checks, DTX mode switching), and are ported with the
next release.
