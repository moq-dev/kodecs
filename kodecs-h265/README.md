# kodecs-h265

H.265 bitstream syntax for Rust: NAL units, video, sequence, and picture
parameter sets with their VUI and HRD, and slice segment headers, parsed.

With `features = ["decode"]`, `Decoder` decodes progressive 8-bit 4:2:0 streams of
the Main profile, up to level 6.2, matching all 136/136 in-scope ITU-T H.265.1
version 1 conformance streams bit for bit, and outputs their pictures in order.
`DecodedPicture::planes` returns cropped I420 views (`Yuv420` / `PlaneRef`). Any
other profile, bit depth or chroma format is `DecodeError::Unsupported`, and
`Sps::check_decoder_scope` checks an SPS against that scope ahead of time.
`decode` stays opt-in so syntax- and DPB-only hardware consumers pay zero decoder
compile or binary cost.

## Quick start (software decode)

Enable `features = ["decode"]` to decode an Annex B stream access unit by access unit:

```rust
use kodecs_h265::{Decoder, Units, au_boundary};

let bytes = std::fs::read("tests/data/main_64x64_bframes_10f.h265")?;
let mut decoder = Decoder::new();
let (mut access_unit, mut has_slice, mut pictures) = (Vec::new(), false, 0);
let mut units = Units::new(&bytes);
while let Some(nalu) = units.next(bytes.len())? {
    let (starts, is_slice) = au_boundary(nalu.data())?;
    if starts && has_slice {
        let result = decoder.decode_access_unit(&access_unit, pictures as u64)?;
        assert_eq!(result.lost, None);
        while let Some(picture) = decoder.next_picture() {
            assert_eq!((picture.width(), picture.height()), (64, 64));
            assert_eq!(picture.planes().y.rows().count(), 64);
            pictures += 1;
        }
        access_unit.clear();
        has_slice = false;
    }
    has_slice |= is_slice;
    access_unit.extend([0, 0, 1]);
    access_unit.extend(nalu.data());
}
if !access_unit.is_empty() {
    assert_eq!(decoder.decode_access_unit(&access_unit, pictures as u64)?.lost, None);
}
decoder.flush();
while let Some(picture) = decoder.next_picture() {
    assert_eq!((picture.width(), picture.height()), (64, 64));
    pictures += 1;
}
assert_eq!(pictures, 10);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Features

- Default (`[]`): H.265 syntax parsing, header writing, and the generic [`dpb`] module.
- `decode`: adds the progressive 8-bit 4:2:0 Main-profile software `Decoder`
  (`Decoder`, `DecodedPicture`, `AccessUnit`, `DecodeError`, `PlaneRef`, `Yuv420`,
  and `Sps::check_decoder_scope`). Checked by semver alongside the default feature set.
- `internals`: exposes internal decoder kernels and vector-set switching for workspace
  conformance tests and `examples/parity`, with no semver promise.

The [`dpb`] module adds the generic H.265 decoded picture buffer. Its Rattle
core proves bounded slot state, reference-picture-set marking, reference-list
construction, and C.5.2 output bumping. The `no_more` entries in
`specs/Allows.antt` rule out heap allocation and system calls in that core's MIR,
which keeps its at most 16 frames in fixed storage. The Rust shell around it still
returns `Vec`s. The safe Rust shell owns opaque handles
such as VA surfaces and maps them to the proven slots. Generated Rattle runtime
code is the crate's only `unsafe` boundary, and `dpb.rs` itself forbids unsafe
code while preserving `UnwindSafe` and `RefUnwindSafe` for the handle container.

- `Sps::parse` takes a borrowed `&Nalu` constructed with `Nalu::new(bytes, limit)`.
  `SpsMetadata::parse` reads catalog fields in one pass and keeps them when the VUI
  or trailing syntax is damaged. `Vps::parse` parses a complete VPS.
- `Parser::parse` and `Parser::next` return typed `Unit` values carrying the
  parameter sets used by each slice. Cloning a parser shares its parameter sets
  through `Arc`. A PPS is read again on demand after every update to its SPS,
  even an identical one. `Parser::pps(id)` returns `None` while the SPS is
  missing or the PPS still needs to be read against it.
  `SliceHeader::header_bit_size` locates the slice data.
- `Sps::three_d_extension` is an `Option<()>` marker for the skipped SPS 3D
  extension syntax.
- `Decoder::decode_access_unit` takes a picture's NAL units, from a peer you don't
  trust. It never panics, and conceals nothing: `AccessUnit::lost` says why a
  picture that is damaged, or that refers to one that is missing, won't come out.
  A picture shares its samples with the decoder through `Arc`, so cloning one is cheap.
- CABAC, the coding tree, prediction, residuals, deblocking and sample adaptive offsets
  are native Rattle, whose proofs cover termination, panics, bounds, and allocation.
  They don't show that the samples are right. For that, the reference harness decodes
  every Main-profile stream of ITU-T H.265.1 version 1 to the MD5 that it comes with,
  tests and fuzzing compare the kernels with scalar twins, and fuzzing compares whole
  streams with FFmpeg.
- The decoder runs on the calling thread.
- `PocTracker` derives each picture's order count and output flags, and changes
  only when you `commit` the update of a picture you kept. `au_boundary` says
  whether a NAL unit can open a picture and whether it is a slice. A new access
  unit starts at the first opening unit after a slice.
- `Units::new` and `Units::next` split an Annex B stream, skipping units whose header is invalid.

Framing and `Parser` enforce the caller’s byte budget, refusing a larger NAL unit with
`ParseError::Budget` before reading it, and an SPS whose picture holds more samples
than its level allows is `ParseError::Level`.

The parser reports malformed syntax as a `ParseError`, never a panic. `Parser` reads the
base layer. NAL units of a higher layer, and the multilayer and 3D extensions
only they use, are `ParseError::Unsupported`. The
[fuzz targets](https://github.com/moq-dev/kodecs/tree/main/kodecs-h265/fuzz)
exercise parsing and decoding whole streams. [Migration notes](MIGRATE.md) cover each breaking release.

The bit reader refuses unescaped payloads over 256 MiB with `ParseError::Budget`
so bit positions fit in 32 bits. A slice may be longer if the caller allows it.
The parser unescapes its first 256 bytes, doubling that prefix as needed up to
256 MiB, and checks for data after the header in place.

## Building and verification

The published crate builds offline with plain Cargo. Git builds use the
workspace's Python 3.11+ driver and pinned `snek` from the Nix dev shell
to check sources and fetch hash-pinned MIR from
<https://mir.moq.dev> or use locally proven MIR. After editing Rattle on
x86-64 or ARM64 Linux, or ARM64 macOS, run `nix develop --command just rattle-prove` and commit the
updated records. `just rattle-check` verifies them without uploading.

The generated crate targets little-endian 64-bit platforms, wasm32 and
32-bit ARM with 8-byte alignment for `u64` and `f64`. It rejects other layouts
at compile time, including 32-bit x86 Linux and Android.

Rattle proves the MIR for 64-bit `core` and `alloc`. The generated Rust API,
runtime and SIMD code form the only `unsafe` boundary. The crate root documents
their safety assumptions. Tests compare the translation with interpreter
answers and FFmpeg.

## Upstream

On 2026-12-26 we imported the parser and `rbsp` from
[kixel-ai/rattle2 at 1709c117](https://github.com/kixel-ai/rattle2/commit/1709c117fae31a8f712789c4afc199338a66ea87)
and exposed the operations needed by Rust callers. The parser originated in
[discord/cros-codecs](https://github.com/discord/cros-codecs), a fork of
ChromiumOS's cros-codecs. The package includes its [BSD-3-Clause license](LICENSE)
and the [MIT notice for rbsp](LICENSE-rbsp-MIT).
