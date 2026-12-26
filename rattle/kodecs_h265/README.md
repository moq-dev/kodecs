# kodecs-h265

H.265 bitstream syntax for Rust: NAL units, video, sequence, and picture
parameter sets with their VUI and HRD, and slice segment headers, parsed.

- `Sps::parse` takes a borrowed `&Nalu` constructed with `Nalu::new(bytes, limit)`, and
  `Sps::parse_without_vui` keeps nothing from the VUI and checks none of its
  values, for an encoder whose VUI breaks the specification's constraints.
  `Vps::parse` does the same for a VPS.
- `Parser` keeps a stream's parameter sets and parses slice segment headers
  against them, reading a PPS again on demand after every update to its SPS, even an identical one.
  `SliceHeader::header_bit_size` locates the slice data.
- `Units::new` and `Units::next` split an Annex B stream, skipping units whose header is invalid.

Framing and `Parser` enforce the caller’s byte budget, refusing a larger NAL unit with
`ParseError::Budget` before reading it, and an SPS whose picture holds more samples
than its level allows is `ParseError::Level`.

The parser reports malformed syntax as a `ParseError`, never a panic. `Parser` reads the
base layer. NAL units of a higher layer, and the multilayer and 3D extensions
only they use, are `ParseError::Unsupported`. The
[fuzz target](https://github.com/moq-dev/kodecs/tree/main/rattle/kodecs_h265/fuzz)
exercises parsing whole streams. [Migration notes](MIGRATE.md) cover each breaking release.

The bit reader refuses unescaped payloads over 256 MiB with `ParseError::Budget`
so bit positions fit in 32 bits. A slice may be longer if the caller allows it.
The parser unescapes its first 256 bytes, doubling that prefix as needed up to
256 MiB, and checks for data after the header in place.

## Building and verification

The published crate builds offline with plain Cargo. Git builds use
`snek-v0.1.0` to check sources and fetch hash-pinned MIR from
<https://mir.moq.dev> or use locally proven MIR. After editing Rattle on
x86-64 Linux, run `nix develop --command just rattle-prove` and commit the
updated records. `just rattle-check` verifies them without uploading.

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
