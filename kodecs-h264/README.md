# kodecs-h264

H.264 bitstream syntax for Rust: NAL units, sequence parameter sets with their
VUI and HRD, picture parameter sets, and slice headers, both parsed and written,
for progressive 8-bit 4:2:0 streams up to High profile.

- `Parser::new(max_bytes)` frames an Annex B stream (`next`) or takes one NAL
  unit (`parse`), keeps the stream's parameter sets, and parses slice headers
  against them. `Sps::parse` takes one SPS NAL unit, and `SpsMetadata::parse`
  reads the catalog fields of any SPS, interlaced or high bit depth included.
- `SpsBuilder`, `PpsBuilder`, and `SliceHeaderBuilder` build what the parser
  reads back. `Sps::write` and `Pps::write` append Annex B NAL units.
  `SliceHeader::write` returns the count of padding bits at the end of the
  header's final byte. Slice data starts at the first of those bits, or at the
  next byte when the count is zero.
- `BitReader` reads the Exp-Golomb syntax H.264 and H.265 share, and `escape`
  and `unescape` add and remove emulation prevention.

The parsers refuse malformed input, and input beyond its level's limits or the
supported scope, with an `Error`. Verus proves they stay within the bounds the
level sets. The
[fuzz target](https://github.com/moq-dev/kodecs/tree/main/kodecs-h264/fuzz)
checks that every SPS, PPS, and slice header that parses writes back to the same
values. [Migration notes](MIGRATE.md) cover the move from 0.1.

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT).
