# Migrating kodecs-h265

## Unreleased

- `Hrd::sub_layers` is now `[Option<SubLayerHrd>; 7]` instead of
  `Vec<SubLayerHrd>`. Signalled layers occupy the first slots in order.
  Unused slots are `None`, including all seven for an inferred HRD.
  Iterate with `hrd.sub_layers.iter().flatten()` and use `.count()` on that
  iterator for the number of layers. For a particular temporal ID, use
  `hrd.sub_layers.get(id).and_then(Option::as_ref)`.
- After an SPS is repeated, replaced or evicted, `Parser::pps(id)` returns
  `None` until the PPS is read against the current SPS. Parse a referring
  slice or send the PPS again to refresh it.
- The opt-in `decode` feature (`Decoder`, `DecodedPicture`, `AccessUnit`,
  `DecodeError`, `PlaneRef`, `Yuv420`, and `Sps::check_decoder_scope`) is now a
  documented, semver-checked public API at the crate root. Internal decoder
  kernels are no longer exported under `features = ["decode"]` (they moved
  behind the unpromised `internals` feature).

## kodecs-h265 0.6 -> 0.7

- `VpsBuilder::framerate` and `SpsBuilder::framerate` now take
  `NonZeroU32`. Wrap a validated frame rate with `NonZeroU32::new(value)`.
  Zero is rejected by the type instead of silently producing `time_scale = 1`.
- `Tools::FALLBACK` is removed. Construct `Tools` with the coding tools
  reported by the encoder or an explicit configuration.

- `ParseError` and `WriteError` are now `#[non_exhaustive]`. Add a wildcard arm to
  exhaustive matches.
- `ParseError` has a new variant, `OutOfMemory`, which the parser and the
  `decode` feature return when an allocation fails. `WriteError` has one too,
  which the header builders return.
- A PPS may come before its SPS. `Parser::parse_pps` returns its id instead of
  `ParseError::MissingSps`, and `Parser::pps(id)` stays `None` until
  `parse_sps` stores the SPS. `parse`, `parse_unit` and `next` return the new
  `Unit::PendingPps { id, sps_id, nalu }` for it. Add it to exhaustive matches,
  and call `pps(id)` after the SPS if you need the parsed PPS. `parse_sps` drops
  a waiting PPS that is malformed. A slice whose SPS never came still fails with
  `MissingSps`. PPSs that wait may together hold as many bytes as the parser's
  limit for one NAL unit, and one beyond that fails with `Budget`.
- `SliceHeader::inherit` returns `Result<(), ParseError>`, since it copies the
  reference lists. On `OutOfMemory` the header is unchanged.
- The new `decode` feature is internal plumbing for a software decoder in
  progress. Its module and `Sps::check_decoder_scope` are hidden from the docs
  and are not yet a stable public API.

## kodecs-h265 0.5 -> 0.6

This release keeps the HEVC wire format unchanged while making the parser API
typed and presence-safe.

- Replace `Sps::parse_without_vui` and the two-pass SPS pattern with
  `SpsMetadata::parse(&nalu)`. Its catalog fields remain available when the VUI
  or trailing syntax returns an error in `metadata.vui`.
- Use `Parser::parse(bytes)` or `Parser::next(&mut stream)` and match the typed
  `Unit` enum. `Unit::Slice` carries `Arc<Sps>` and `Arc<Pps>` for the exact
  parameter sets used by its header. `Parser::clone` shares staged parameter
  sets, and `Parser::duplicate` is removed.
- `Sps::peek_id` and `Pps::peek_id` take `&Nalu`. `Sps::visible_rectangle` and
  `Sps::max_dpb_size` borrow the SPS.
- Presence-dependent syntax is represented by `Option` substructures on SPS,
  PPS, VUI, and VPS. Use `Pps::scaling_lists(&sps)` to resolve PPS, SPS, and
  HEVC default scaling lists. `Pps::diff_cu_qp_delta_depth` is `Option<u8>`.
  `Sps::three_d_extension` is `Some(())` when the skipped 3D extension syntax
  is signalled.

## kodecs-h265 0.4 -> 0.5

The package name stays the same. The parser now uses native Rattle and its own
`rbsp` reader. It no longer depends on `kodecs-h264`. The HEVC wire format is
unchanged.

- Replace `Nalu::next(&mut cursor, limit)` with `Units::new(bytes)` and a loop
  over `while let Some(nalu) = units.next(limit)?`. End of stream is `Ok(None)`
  in place of `Error::NoStartCode`. An invalid header is skipped. Exceeding the
  framing budget ends the stream with `ParseError::Budget`.
- For a single NAL, construct `let nalu = Nalu::new(bytes, limit)?;` without
  the start code. Pass `&nalu` to `Sps::parse`, `Sps::parse_without_vui` or
  `Vps::parse` in place of the byte slice and budget. Both `Sps::peek_id` and
  `Pps::peek_id` take the escaped `nalu.payload()` without the two header bytes.
- Replace `NaluHeader` and `NaluType` with `nalu.kind()` (the raw six-bit
  number, including 32 for VPS, 33 for SPS and 34 for PPS), `layer()`,
  `temporal_id()`, `is_slice()`, `is_irap()` and `is_idr()`. `data()` includes
  the header. Keep the backing bytes or copy them before dropping the input.
  There is no `into_owned()` on the borrowed NAL.
- Keep the limit you pass to `Parser::new(limit)` if you used `max_nal_bytes()`.
  The parser checks this limit independently. `parse_vps`, `parse_sps` and
  `parse_pps` return a `u8` ID. Replace `get_vps`, `get_sps` and `get_pps`
  with `vps(id)`, `sps(id)` and `pps(id)`, which return owned copies. To find
  the SPS for a PPS use `parser.sps(pps.seq_parameter_set_id)`. Every repeated
  SPS marks its PPSs for reparse on the next referring slice, even if the SPS
  is unchanged.
- Replace `parse_slice_header(nalu)` with `parse_slice(&nalu)`. Keep the NAL
  alongside the returned `SliceHeader` in place of `Slice`. Match `header.type_`
  against `SliceType::{I, P, B}`. Call `header.inherit(&independent)` only when
  `header.dependent_slice_segment_flag` is set and the previous independent
  segment belongs to this picture with the same PPS and SPS. Unlike
  `Slice::replace_header`, this overwrites fields without checking the flag.
  Use `parser.duplicate()` in place of `parser.clone()`.
- For coded dimensions use `pic_width_in_luma_samples` and
  `pic_height_in_luma_samples` (both `u16`) in place of `width()` and `height()`.
  `visible_rectangle()` and `max_dpb_size()` consume the SPS. Clone it first
  if you still need it. `Point` and `Rect` now have fixed `u32` coordinates.
  Use `profile_tier_level.general.profile_idc` and
  `profile_tier_level.general_level_idc` in place of `Profile` and `Level`.
- To replace `ProfileInfo::profile_compatibility_flags()`, pack flag 0 into
  the high bit with `info.profile_compatibility_flag.into_iter().fold(0u32, |bits, flag| bits << 1 | u32::from(flag))`.
  The SPS parser checks the level limit. Callers that used `Level::max_luma_ps()`
  for their own limits can look up `general_level_idc` in H.265 Table A.8.
- Parse fixtures to construct test values. No parsed type, such as `Sps`, `Hrd`
  or `ProfileInfo`, implements `Default` any more. Log the NAL kind and parameter
  set IDs directly because `Nalu` and `Parser` no longer implement `Debug`.
- Replace the `Error` enum and `kodecs_h265::Result<T>` with `ParseError` and
  `Result<T, ParseError>`. Match `Range(value, min, max)` as a tuple and
  `NalType(kind)` by numeric type. `ParseError` is not `#[non_exhaustive]`, so
  keep a wildcard arm to stay ready for later variants.

The bit reader now refuses unescaped payloads over 256 MiB with
`ParseError::Budget` to keep bit positions in `u32`. Framing uses the caller's
limit. A slice can be longer than 256 MiB when that limit allows it. The parser
unescapes a 256-byte prefix, doubling it as needed up to 256 MiB, and checks
for data after the header in place.

The generated code requires a little-endian 64-bit target, wasm32 or 32-bit
ARM, with 8-byte alignment for `u64` and `f64`. Builds for 32-bit x86 Linux
and Android now fail at compile time.

Published packages contain Rust generated by `mir2rs`. They build offline with
plain Cargo. Git builds require Python 3.11+ as `python` and the workspace's
pinned `snek`. The crate root describes the generated runtime's safety
assumptions and the limits of the proof.

## kodecs-h265 0.3 -> 0.4

`ProfileInfo` now exposes `constraint_indicator_flags: [u8; 6]` in bitstream order,
including reserved bits. Add this field to struct literals and exhaustive patterns.
Use `[0; 6]` for an unconstrained default profile. The parser fills both the bytes
and the existing individual flags. Changing one after parsing does not update the other.

## kodecs-h265 0.2 -> 0.3

Every parse of a NAL unit takes a byte budget, refusing a larger unit with `Error::Budget`
before reading it:

- `Nalu::new(nal)` and `Nalu::next(cursor)` become `Nalu::new(nal, max_bytes)` and
  `Nalu::next(cursor, max_bytes)`. `Nalu::new` counts trailing zeros. `Nalu::next` counts
  every byte up to the next three-byte start code but that start code, leading bytes and
  trailing zeros included, and on `Error::Budget` moves the cursor to the end of the stream.
- `Vps::parse(nal)`, `Sps::parse(nal)`, and `Sps::parse_without_vui(nal)` take `max_bytes`
  after `nal`.
- `Parser::default()` becomes `Parser::new(max_bytes)`, and `Parser::max_nal_bytes` returns it.

Pass the largest unit your input can hold, such as the access unit size your transport
bounds; Level 6.2 High tier's CPB, 110,000,000 bytes for Main and Main 10, bounds any
conforming access unit.

An SPS whose picture holds more luma samples than its level's `MaxLumaPs` (A.4.1) is now
`Error::Level`, even through `Sps::parse_without_vui`. A level Table A.8 lacks takes Level
6.2's limit, and Level 8.5 (`general_level_idc` 255) has none. A parser that refuses a unit
over its budget replaces no parameter set, so drop none of your own copies on
`Error::Budget`.
