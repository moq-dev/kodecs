# [M] Extract codec bitstream parsers needed by kodecs-flv

## Goal

`kodecs` parses the AAC/ADTS, AV1, VP9, H.264, and Opus configs and frame
headers that FLV and other containers need, without MoQ types, so `kodecs-flv`
and `moq` share one tested implementation.

## Plan

Imported from [#543](https://github.com/moq-dev/kodecs/issues/543) (first slice,
scoped to the parsers `kodecs-flv` invokes so the pilot does not wait on
VP8/FLAC/CEA-608 or [#539](https://github.com/moq-dev/kodecs/issues/539)).

Settled (2026-12-25, maintainer, `/quest-import` of
[#543](https://github.com/moq-dev/kodecs/issues/543)):

- ✅ Extract the remaining pure codec and caption parsers as **one crate per
  codec/format** alongside adding H.264, H.265, and Opus helpers to existing
  `kodecs-h264`, `kodecs-h265`, and `kodecs-opus` (rejected: one shared parser
  crate; AAC/AV1 subset only; closing until `hang-media-core`).
- ✅ Evaluate each new or updated crate against `moq-dev/moq` via an uncommitted
  `[patch.crates-io]` override before merging or publishing to crates.io,
  following the draft-PR keep/drop gate in [README.md](/quest/m2/moq-mux/README.md)
  (rejected: publishing to crates.io before `moq`'s verdict).

Scope and placement:

- **Existing codec crates (`kodecs-h264`, `kodecs-opus`)**:
  - Move pure H.264 config/header helpers into `kodecs-h264` and
    `OpusHead`/`OpusTags` config helpers into `kodecs-opus`.
  - Reuse `kodecs_h264::split_annex_b` (following
    `kodecs-h265/src/nal.rs:265` and
    [consolidate.md](/quest/m2/kodecs-mpegts/consolidate.md)) instead of
    importing `moq-mux/src/codec/annexb.rs` as another start-code scanner.
  - Leave `kodecs-h265` untouched here (deferred to
    [h265-parsers.md](/quest/m2/moq-mux/h265-parsers.md) after
    [#539](https://github.com/moq-dev/kodecs/issues/539) per
    [h264-streaming-slice-header.md](/quest/m1/h264-streaming-slice-header.md)).
- **New single-format crates** (pure sans-IO Rust with no MoQ types; each
  returns its own plain Rust types while `moq` keeps `hang` catalog mapping;
  note [#222](https://github.com/moq-dev/kodecs/issues/222) and
  [#223](https://github.com/moq-dev/kodecs/issues/223) were closed as not
  planned for full audio decoders/encoders, not bitstream config parsers):
  - **AAC / ADTS** (`kodecs-aac`): `AudioSpecificConfig` and ADTS framing/header
    parsing from `moq-mux/src/codec/aac/{mod.rs,adts.rs}` (~676 + 218 non-test
    LOC), excluding the MoQ importer/splitter (`aac/mod.rs:426`).
  - **AV1** (`kodecs-av1`): sequence header, `av1C` config, and OBU framing
    parsing replacing `scuffle-av1` at
    `moq-mux/src/codec/av1/{import.rs:14-15,split.rs:13}`, excluding the MoQ
    splitter.
  - **VP9** (`kodecs-vp9`): `vpcC` and frame header parsing from
    `moq-mux/src/codec/vp9/mod.rs` (~280 non-test LOC).

Non-goals (stay in `moq` or sibling quests):

- MoQ-coupled splitters and importers (`h264/split.rs:42`, `av1/split.rs:30-31`,
  `aac/mod.rs:426`) and `hang` catalog helpers (`color.rs:9`, `spatial.rs:8`);
  define plain codec-neutral value types in `kodecs` only where containers
  actually need them.
- Full audio decoders/encoders, changes to `kodecs-h264`'s Verus proof surface
  (`AGENTS.md`), or edits to hand-written `kodecs-h265`.

Verification and verdict:

- Add unit tests, round-trip/property checks where applicable, and fuzz targets
  on hostile/truncated bytes for every new parser (fail loud with typed errors,
  never panic or guess).
- Run `nix develop --command just ci`, evaluate the draft PR against
  `moq-dev/moq`'s `quest/0.24/kodecs-parsers.md` locally via an uncommitted
  `[patch.crates-io]` override, report the real `moq` diff, and pause under PR
  `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging or
  publishing.

## Related

- [#543](https://github.com/moq-dev/kodecs/issues/543) - first slice of pure codec parser extraction needed by `kodecs-flv`
- [Consolidate kodecs-mpegts Annex-B and modules](/quest/m2/kodecs-mpegts/consolidate.md) - reuses `kodecs_h264::split_annex_b` rather than adding another start-code scanner
- [Spike: Expose zero-alloc Packet, typed config, and infallible controls in kodecs-opus](/quest/m2/kodecs-opus-api-spike.md) - sibling `kodecs-opus` work that leaves `OpusHead`/`OpusTags` helpers to `#543`
