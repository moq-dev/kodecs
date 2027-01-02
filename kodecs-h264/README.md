# kodecs-h264

Clean-room H.264 in Rust and Rattle under MIT or Apache-2.0, with the included
`rbsp` implementation under BSD-3-Clause. Decode progressive 8-bit 4:2:0
through High profile, encode Constrained Baseline, Main or High I and P pictures,
or parse and write bitstreams without enabling either codec. The decoder
matches [99/99 in-scope ITU-T H.264.1 streams](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264-harness)
bit for bit. Its cores, from the bits to the reconstructed samples, are native Rattle, whose
proofs rule out panics, endless loops, and accesses out of bounds in their MIR.
[Verification](#verification) says what that covers and what only tests do.

## Quick start

Encode a gray I420 frame and decode its Annex B access unit with the default features.

```rust
use kodecs_h264::{Decoder, Encoder, PlaneRef, Yuv420, encode::Config};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut encoder = Encoder::new(Config::new(16, 16, (30, 1)))?;
    let y = PlaneRef { data: &[128; 256], stride: 16, width: 16, height: 16 };
    let c = PlaneRef { data: &[128; 64], stride: 8, width: 8, height: 8 };
    let mut out = Vec::new();
    let encoded = encoder.encode(Yuv420 { y, cb: c, cr: c }, false, &mut out)?;
    assert!(encoded.keyframe);

    let mut decoder = Decoder::new();
    let unit = decoder.decode_access_unit(&out, 0)?;
    assert_eq!(unit.lost, None);
    let picture = decoder.next_picture().unwrap();
    assert_eq!((picture.width(), picture.height()), (16, 16));
    Ok(())
}
```

For a continuous stream, follow the [round trip](https://github.com/moq-dev/kodecs/blob/main/kodecs-h264/examples/roundtrip.rs)
(`nix develop --command cargo run -p kodecs-h264 --example roundtrip` in the workspace).

- `encode` appends. Call `out.clear()` before each frame to reuse one buffer.
  `set_rate` cannot exceed the original SPS level's `MaxBR`.
- Give `decode_access_unit` the Annex B NAL units of one picture, and check what
  it returns: a picture `lost` to damage or a missing reference, or an earlier one
  `abandoned` with slices missing, never comes out. Decoding goes on, at the
  latest from the next IDR picture or recovery point. An `Err` is about the stream
  instead: `decode::Error::Unsupported` won't pass until the stream changes.
- Drain `next_picture()` after each unit and again after `flush()`, which returns
  the tag of a last picture still missing slices. If the VUI omits `max_num_reorder_frames` and you know the pictures arrive in
  output order, set `decode::Config::reorder` to `Some(0)` to avoid a full-buffer wait.
- To decode a slice before all of it arrives, feed `Decoder::unit` each NAL unit
  in pieces, starting at its header. Leaving the Annex B `00 00 01` prefix on it can
  silently discard it as `NaluType::Unspecified(0)`.
- A decoded `PlaneRef` spans `(height - 1) * stride + width` bytes. Copy the
  first `width` samples of each `data.chunks(stride)` row, including the short last row.

## Syntax and codec support

The parsers take frames and fields (PAFF and MBAFF), 4:0:0 to 4:4:4, and bit
depths up to 14. `Sps::check_decoder_scope` tells a decoder whether a sequence
is progressive 8-bit 4:2:0 within a Table A-1 level (promoting an understated
wire `level_idc` via `Sps::effective_level`).

- `Parser::new(max_bytes)` frames an Annex B stream (`next`) or takes one NAL
  unit (`parse`), keeps the stream's parameter sets, and parses slice headers
  against them, handing each slice the `Arc<Sps>` and `Arc<Pps>` it used and every
  unit its own bytes. It reads a slice no further than its header, whatever the picture's
  size, so damage in the slice data is left for the decoder to find. Data partitions B and C
  and the SVC and MVC extensions' slices come out unread as `Unit::Unsupported`. `parse_unit`
  takes a `Nalu` you already framed. `Sps::parse` takes one SPS NAL unit, and `SpsMetadata::parse`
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
  and intra prediction, and scaling matrices. Feed it an access unit at a time with
  `decode_access_unit`, which decodes at most one picture and says what came of it,
  or each NAL unit through the handle `unit` returns, whole with `finish_with` or
  in pieces as they arrive with `push` and `finish`, which decodes every macroblock
  each piece completes. Take each `Picture` ready
  for output with `next_picture`; `flush` releases the rest. A picture is ready
  at its last macroblock when the stream needs no reordering
  (`max_num_reorder_frames` of 0, or picture order count type 2). Build it with
  `Decoder::with_config` to give the reorder depth of a stream that states none, which
  otherwise waits for its buffer to fill, and to refuse levels above `max_level`, 5.2 by
  default, which bounds picture memory and each NAL unit's byte budget. Oversized NAL
  units fail with `Error::Budget`. It matches every in-scope conformance stream bit for
  bit, decodes the base layer of an SVC or MVC stream by skipping the extensions'
  NAL units, and returns `Error::Unsupported` for unsupported tools such as
  interlacing. A damaged stream fails with another `Error`, never
  concealed, except that a picture goes out at its last macroblock, before the
  bytes after it are checked: damage there costs the pictures predicted from it.
  `decode::Error` sorts failures into a lost picture, a damaged stream, and one
  outside the decoder's scope, with the `Error` as its source.
  After a lost reference picture, P and B pictures fail until the next IDR
  picture or recovery point SEI message with a `recovery_frame_cnt` of 0, where
  an open-GOP stream can also be joined.
- `Encoder::encode(frame, key, out)` appends an 8-bit 4:2:0 frame as Annex B at
  the `encode::Rate` in `encode::Config`: a fixed QP, or a target bitrate held on
  average (`Variable`) or also within a one-second buffer (`Constant`), WebCodecs'
  `bitrateMode`s. Both bitrate modes limit IDRs to 100 ms of bitrate (200 ms
  for rendered content) or one frame's budget, whichever is larger. If even
  QP 51 cannot fit, the encoder still emits the frame. Set
  `Config::video_signal` to a typed `encode::Signal` to label the
  input range and optional colour description in each SPS. This leaves samples
  unchanged and defaults to omitting video signal information. `Encoder::set_rate` retunes the rate in place, within the SPS level's
  `MaxBR`. The first frame and each frame with `key`
  set start with the SPS, PPS and an IDR picture, and return `keyframe` as true. Every other picture is a P
  picture predicted from the previous reconstruction. The encoder tries skip,
  motion compensation of 16x16 to 8x8 blocks to quarter-pixel precision, and
  16x16 and 4x4 intra prediction. In frames that look drawn, such as screen
  captures, it also looks for text that scrolled by up to 128 pixels, and leaves
  small residuals uncoded. Macroblocks that overflow are coded as `I_PCM`.
  `Config::profile` picks the profile: Constrained Baseline by default, which
  codes with CAVLC, or `Profile::Main`, which codes with CABAC. On this
  repository's camera, screen and slide sources at QPs 22 to 37, Main took 13 to
  30% fewer bits than Constrained Baseline at the same PSNR, and at live bitrates
  0.9 to 1.1 times as long a P picture. `Profile::High` adds an 8x8 transform with
  its own intra prediction, and chooses residuals by their squared error and CABAC
  bits. Set `Config::adaptive_quantization = true` with High to lower the QP of a
  camera frame's flat macroblocks at a bitrate, using that frame alone. This is
  off by default because it improves SSIM but costs PSNR and VMAF on both camera
  sources. Fixed QPs stay uniform. High took another 13 and 15% fewer bits
  than Main on the camera sources and 2 and 20% on the screens, saved nothing on
  the slides, and took about 1.3 times as long.
  `reconstruction()` returns the deblocked picture. Tests compare it bit for
  bit with this decoder, FFmpeg, and OpenH264. `Config::threads`, 1 by default,
  codes rows of macroblocks at once on that many threads: the same bytes in less
  time. With `threads > 1` on native targets, the encoder lazily starts
  `threads - 1` persistent worker threads on the first `encode` call, reuses
  their wavefront grids and row buffers across frames, and joins every thread on
  `Drop` (at 1080p on 8 threads, about 8 MiB of reusable buffers and 7 idle
  threads per live encoder). `threads = 1` and `wasm32` allocate no pool and
  start no threads.

- `dpb::Dpb<H>` is the decoded picture buffer alone, for a decoder that leaves
  the samples to hardware, as `kodecs-vaapi` does. It marks references (8.2.5),
  builds reference picture lists (8.2.4), and orders output (C.4) for frames,
  each with a handle of any type `H`.

## Features

`Decoder` and `Encoder` sit behind the default `decode` and `encode` features;
`default-features = false` leaves the syntax alone, as `kodecs-mpegts` takes it.
The `dpb` feature, which `decode` brings, adds only the buffer.
The `internals` feature names each motion compensation kernel for this
repository's tests and per-kernel benchmarks, outside any semver promise.

## Verification

The parsers refuse malformed input, frames larger than level 6.2 allows, and
slice groups with an `Error`. When an SPS understates `level_idc`,
`Sps::effective_level` promotes it to the smallest Table A-1 level that fits
the picture and its declared DPB (up to level 6.2), and `Decoder` enforces
`Config::max_level` against that effective level.

Four kinds of check cover the decoder, each a different part of it:

- **Rattle proofs of the 64-bit MIR.** The syntax parser, CAVLC and CABAC slice data,
  motion vector and direct prediction, weighting, intra prediction, residuals,
  reconstruction, deblocking, picture sizing and padding, and the decoder's policy (scope,
  level and NAL budgets, output reorder depth, and what a loss costs) all terminate and never
  panic, overflow, or index out of bounds, whatever the input. That says nothing of whether a
  sample is the right one, which the tests below check.
- **The `mir2rs` translation and its runtime.** They turn that MIR into the Rust that you
  build, and are tested rather than proven: with Rattle's interpreter on recorded inputs,
  and between scalar, SIMD, and 32-bit builds.
- **The Rust shell.** `#![forbid(unsafe_code)]` modules own what Rattle doesn't: the
  `Arc<Picture>` pool and the pictures of each reference list, the output queue, receiving a
  unit in pieces, and the order of the steps, which includes filling gaps in `frame_num`.
  Unit tests check them, and the generated code checks each picture's planes and motion
  against the size that it was given, so a mistake there is an error, not undefined behavior.
- **Tests of the whole decoder.** The conformance streams, comparison with FFmpeg and
  OpenH264, the fuzz targets, and AddressSanitizer runs.

The proofs also cover the forward transform and quantization kernels. Their contracts
cover CABAC register bounds and decision transitions, luma quarter samples,
chroma eighth samples, bi-predictive weighting, rounding, and leaving the
destination unchanged on rejected blocks, including both planes for paired
chroma. They leave out the `codIOffset` after each CABAC bin, the bin that a
bypass returns, and Exp-Golomb values, which the `matches_spec` test compares
with the standard's procedures.

Intra prediction and deblocking share Rattle kernels between the decoder
and encoder reconstruction. The MIR proofs cover termination, bounds and
leaving the destination unchanged on rejected predictions and single edges.
Tests compare the generated vector paths with the scalar equations for
prediction, boundary strength and filtering.

The Main and High encoders' CABAC emitter runs in Rattle too. Its MIR proofs cover
termination and safety from macroblock binarization through byte output,
the normalized interval and pending-bit bounds, the 3200-bit overflow test
and the minimum number of `cabac_zero_word`s. Tests compare the emitted bins
with a bit-at-a-time decoder and the streams across worker counts. The
encoder still supplies the macroblock choices and initialization table.

The syntax writer, picture order count and CAVLC emitter are Rattle too, with
proofs of termination and safety, and of the bit count each write adds. Tests
compare the translation with Rattle's interpreter, read back what they write, and
check known vectors, bit-at-a-time writes and worker counts.

The encoder's half samples, sums of absolute differences, Intra 4x4 candidates,
DC levels and chroma prediction past a picture's edges are Rattle kernels too, with
proofs of termination and safety. Contracts give the exact values of the DC levels,
of chroma with its edges repeated, and of one run of `b`, `h` and `j` half samples. Tests
compare the rest with scalar equations: the passes over whole rows of half samples,
the sums, and the candidates, which must match the decoder's predictions.

Rust that isn't proven, but tested and under `#![forbid(unsafe_code)]`, makes every
other choice in `encode`: motion and mode search, scrolling, threads, and how
`Coder::{write, code, add, pcm}` puts a macroblock together from the kernels and
writers. The writers refuse a macroblock past 3200 bits, and that Rust then falls
back to `I_PCM`. Tests decode the streams and compare every picture with the
encoder's reconstruction.

The floating-point bit costs in `encode/bits.rs` and frame rate control in
`encode/rate.rs` are tested Rust heuristics. The A.3.1 `MinCR` access-unit caps
there are a tested level-conformance boundary, not a proven one. `min_cr_caps` checks `au_bits` and
`Control::room` for IDR and P pictures. The `rate_control_*` tests exercise
bitrate retries, which stop at QP 51. Fixed QP has no such cap.

The state behind `dpb` is written in Rattle, whose proofs cover the Rattle MIR:
it never panics or loops, holds at most 16 frames and never grows past its
limits, names only reference frames it holds in each list, gives each
`LongTermFrameIdx` to one frame, and outputs the least picture order count first.

These proofs stop at MIR. Tests cover the `mir2rs` translation, its private
unsafe runtime, and the safe Rust callers. They compare motion compensation,
picture-edge clamping, weighting, and residual scaling with the standard's equations,
and cover streaming and moving the `dpb` handles. Unit tests, `klaw` models, and the conformance streams
check the `dpb` wrapper. On 64-bit targets the translation leaves out the bounds
and overflow checks that the proofs make redundant.

The `no_more` entries in its and `rbsp`'s `specs/Allows.antt` rule out heap allocation and
system calls in the Rattle MIR for the decoded picture buffer, the CABAC engine, all of slice
decoding and the decoder's policy, transform and quantization, and the other encoder kernels.
The rest of the core, which is the syntax parser, picture allocation and encoder writers, is held to
`fallible_allocations`: an allocation that fails is
`Error::OutOfMemory` rather than an abort. `tests/out_of_memory.rs` fails allocations one at a time and
checks that a parameter set there was no memory for is forgotten, that a picture is reported lost,
and that a frame the encoder failed on can be coded again as if it had never been tried.

The Rust shell is outside that. Its own allocations, such as the encoder's cache of half samples, up to
three luma planes for each reference, a unit received in pieces, each `Arc<Sps>` and the lists of the
`dpb` wrapper, end the process without memory as any `Vec` does, and so do the calls that can't return an error: `escape` and cloning a `Parser`.
Tests cover the Rust adapters.

The [fuzz targets](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264/fuzz)
check that every SPS, PPS, and slice header that parses writes back to the same
values, that a stream decodes the same pushed in random pieces as whole, and that
every access unit's picture is output or reported lost, never both.
The `kernels` target compares motion compensation kernels with their scalar
counterparts, using guard pages to catch out-of-bounds accesses.
The conformance streams decode bit for bit with every motion compensation kernel
set the CPU runs.

## Packaging and targets

The published crate includes the generated Rust and builds offline with Cargo
alone. For a Git checkout use the workspace Nix shell and run
`just rattle-check` before building.

All feature sets use the generated runtime, including syntax-only builds.
It supports little-endian 64-bit targets, wasm32, and 32-bit Arm.
[Migration notes](MIGRATE.md) cover each breaking release.

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), together with [BSD-3-Clause](LICENSE-rbsp) for the included `rbsp` implementation.
