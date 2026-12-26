# kodecs-h264

Clean-room H.264 in Rust under MIT or Apache-2.0. Decode progressive 8-bit
4:2:0 through High profile, encode Constrained Baseline I and P pictures,
or parse and write bitstreams without enabling either codec. The decoder
matches [99/99 in-scope ITU-T H.264.1 streams](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264-harness)
bit for bit. Verus checks parser bounds, reference management and motion
compensation kernel contracts.

## Quick start

Encode a gray I420 frame and decode its Annex B access unit with the default features.

```rust
use kodecs_h264::{Decoder, Encoder, PlaneRef, encode::Config, split_annex_b};

fn main() -> Result<(), kodecs_h264::Error> {
    let mut encoder = Encoder::new(Config::new(16, 16, (30, 1)))?;
    let y = PlaneRef { data: &[128; 256], stride: 16, width: 16, height: 16 };
    let c = PlaneRef { data: &[128; 64], stride: 8, width: 8, height: 8 };
    let mut out = Vec::new();
    encoder.encode([y, c, c], false, &mut out)?;

    let mut decoder = Decoder::new();
    let mut stream = out.as_slice();
    while let Some(nal) = split_annex_b(&mut stream, out.len())? {
        decoder.unit(0).finish_with(nal)?;
    }
    let flush = decoder.flush();
    let picture = decoder.next_picture().unwrap();
    assert_eq!((picture.width(), picture.height()), (16, 16));
    flush?;
    Ok(())
}
```

For a continuous stream, follow the [round trip](https://github.com/moq-dev/kodecs/blob/main/kodecs-h264/examples/roundtrip.rs)
(`cargo run -p kodecs-h264 --example roundtrip` in the workspace).

- `encode` appends. Call `out.clear()` before each frame to reuse one buffer.
  `set_rate` cannot exceed the original SPS level's `MaxBR`.
- Feed `Decoder::unit` one NAL starting at its header. Leaving the Annex B
  `00 00 01` prefix on it can silently discard it as `NaluType::Unspecified(0)`.
- Drain `next_picture()` after each unit and again after `flush()`. Even
  `Err(Error::Incomplete)` from `flush()` leaves complete pictures queued.
  If the VUI omits `max_num_reorder_frames` and you know the pictures arrive in
  output order, set `decode::Config::reorder` to `Some(0)` to avoid a full-buffer wait.
- A decoded `PlaneRef` spans `(height - 1) * stride + width` bytes. Copy the
  first `width` samples of each `data.chunks(stride)` row, including the short last row.

## Syntax and codec support

The parsers take frames and fields (PAFF and MBAFF), 4:0:0 to 4:4:4, and bit
depths up to 14. `Sps::check_decoder_scope` tells a decoder whether a sequence
is progressive 8-bit 4:2:0 within its level.

- `Parser::new(max_bytes)` frames an Annex B stream (`next`) or takes one NAL
  unit (`parse`), keeps the stream's parameter sets, and parses slice headers
  against them, handing each slice the `Arc<Sps>` and `Arc<Pps>` it used. `Sps::parse` takes one SPS NAL unit, and `SpsMetadata::parse`
  reads the catalog fields of any SPS, keeping them when its VUI is damaged.
- `SpsBuilder`, `PpsBuilder`, and `SliceHeaderBuilder` build what the parser
  reads back. `Sps::write` and `Pps::write` append Annex B NAL units.
  `SliceHeader::write` returns the count of padding bits at the end of the
  header's final byte. Slice data starts at the first of those bits, or at the
  next byte when the count is zero.
- `BitReader` reads the Exp-Golomb syntax H.264 and H.265 share, and `escape`
  and `unescape` add and remove emulation prevention.
- `Decoder` decodes progressive 8-bit 4:2:0 up to High profile. It takes I, P,
  and B slices in order with CAVLC or CABAC, weighted prediction, 8x8 transforms
  and intra prediction, and scaling matrices. Feed it each NAL unit
  through the handle `unit` returns, whole with `finish_with` or in pieces as
  they arrive with `push` and `finish`, which decodes every macroblock each
  piece completes, and take each `Picture` ready
  for output with `next_picture`; `flush` releases the rest. A picture is ready
  at its last macroblock when the stream needs no reordering
  (`max_num_reorder_frames` of 0, or picture order count type 2). Build it with
  `Decoder::with_config` to give the reorder depth of a stream that states none, which
  otherwise waits for its buffer to fill, and to refuse levels above `max_level`, which
  bounds picture memory and each NAL unit's byte budget. Oversized NAL units fail with
  `Error::Budget`. It matches every in-scope conformance stream bit for
  bit, decodes the base layer of an SVC or MVC stream by skipping the extensions'
  NAL units, and returns `Error::Unsupported` for unsupported tools such as
  interlacing. A damaged stream fails with another `Error`, never
  concealed, except that a picture goes out at its last macroblock, before the
  bytes after it are checked: damage there is reported after the picture, by the
  unit's later `push` or `finish`.
  After a lost reference picture, P and B pictures fail until the next IDR
  picture or recovery point SEI message with a `recovery_frame_cnt` of 0, where
  an open-GOP stream can also be joined.
- `Encoder::encode(frame, key, out)` appends an 8-bit 4:2:0 frame as Annex B at
  the `encode::Rate` in `encode::Config`: a fixed QP, or a target bitrate held on
  average (`Variable`) or also within a one-second buffer (`Constant`), WebCodecs'
  `bitrateMode`s. Each frame's QP follows its predicted bits, so no frame is
  dropped. Set `Config::video_signal` to a typed `encode::Signal` to label the
  input range and optional colour description in each SPS. This leaves samples
  unchanged and defaults to omitting video signal information. `Encoder::set_rate` retunes the rate in place, within the SPS level's
  `MaxBR`. The first frame and each frame with `key`
  set start with the SPS, PPS and an IDR picture. Every other picture is a P
  picture predicted from the previous reconstruction. The encoder tries skip,
  16x16 motion compensation to quarter-pixel precision, and 16x16 and 4x4 intra
  prediction. It writes CAVLC, using `I_PCM` for macroblocks that overflow.
  `reconstruction()` returns the deblocked picture. Tests compare it bit for
  bit with this decoder, FFmpeg, and OpenH264. `Config::threads`, 1 by default,
  codes rows of macroblocks at once on that many threads, started by each call
  and gone when it returns: the same bytes in less time. On a 64-core Arm server,
  1080p camera video encoded 1.9 times as fast on 2 threads, 3.4 on 4, and
  5.8 on 8.

`Decoder` and `Encoder` sit behind the default `decode` and `encode` features;
`default-features = false` leaves the syntax alone, as `kodecs-mpegts` takes it.

The parsers refuse malformed input, frames larger than their level allows, slice
groups, data partitions B and C, and the SVC and MVC extensions with an `Error`.
Verus proves they stay within the bounds the largest level sets, and that the
decoder's CAVLC macroblock parsers, reference picture management, and picture
sizing do too. Verus also proves that luma `filter` and `blend` calls through
`mc::interpolate` meet their memory contracts. Conformance streams and fuzzing
check CABAC. The
[fuzz targets](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264/fuzz)
check that every SPS, PPS, and slice header that parses writes back to the same
values, and that a stream decodes the same pushed in random pieces as whole.
The `kernels` target compares motion compensation kernels with their scalar
counterparts, using guard pages to catch out-of-bounds accesses.
The conformance streams decode bit for bit with every motion compensation kernel
set the CPU runs, which the `internals` feature names for this repository's
tests and per-kernel benchmarks, outside any semver promise.
[Migration notes](MIGRATE.md) cover each breaking release.

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT).
