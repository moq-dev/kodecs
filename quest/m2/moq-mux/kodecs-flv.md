# [M] Extract sans-IO kodecs-flv

## Goal

A sans-IO `kodecs-flv` reads and writes FLV files and bare tag bodies, including
enhanced RTMP, so RTMP and FLV share one parser without synthesizing a file.

## Plan

Imported from [#542](https://github.com/moq-dev/kodecs/issues/542).

Settled (2026-12-25, maintainer, `/quest-import` of
[#542](https://github.com/moq-dev/kodecs/issues/542)):

- ✅ Build `kodecs-flv` as the pilot container extraction from `moq-mux`,
  evaluate it against `moq-dev/moq`'s `quest/0.24/kodecs-flv.md` via an
  uncommitted `[patch.crates-io]` override before merging or publishing
  (following the draft-PR keep/drop gate in
  [README.md](/quest/m2/moq-mux/README.md)), and publish `kodecs-flv`
  (currently unclaimed on crates.io) only after `moq`'s keep verdict (rejected:
  publishing before `moq`'s verdict).

Scope and design:

- **Pilot container**: smallest `moq-mux` container (~3,121 non-test LOC in
  `moq-mux/src/container/flv`), wiring FLV tag config decoding to the extracted
  AAC, AV1, H.264, Opus, and VP9 parsers (invoked at
  `flv/import.rs:457,483,588,763-764,1157,1165`). For H.265 tags, use
  `kodecs-h265`'s existing public API (`Sps::parse` / `Sps::parse_without_vui`)
  without modifying hand-written `kodecs-h265` ahead of
  [#539](https://github.com/moq-dev/kodecs/issues/539);
  [h265-parsers.md](/quest/m2/moq-mux/h265-parsers.md) cleans up double-parsing
  once `#539` lands.
- **Bare tag bodies + full FLV framing**: expose parsing and writing of bare
  audio/video/script FLV tag bodies directly alongside full FLV file headers and
  `PreviousTagSize` framing. Because `kodecs-rtmp` (`kodecs-rtmp/src/lib.rs:16`)
  passes FLV tag bodies through unparsed, `moq-rtmp`
  (`rs/moq-rtmp/src/flv.rs:1-20`, `dial.rs:376,762,774`) can drop wrapping RTMP
  payloads into fake FLV files.
- **Enhanced RTMP**: preserve enhanced RTMP tag parsing and serialization
  (FourCC / multitrack packet types and sequence headers) cleanly in the sans-IO
  API.
- **Port pending `moq` fixes**: audit and deliberately port any fixes from
  `moq-dev/moq`'s pending FLV quests (`flv-av1c-decode.md`,
  `flv-metadata-successor-matching.md`) so nothing regresses when `moq` adopts
  `kodecs-flv`.

Non-goals (stay in `moq`):

- MoQ-specific H.264/H.265 import pipelines, CEA-608 caption track routing,
  `hang` catalog hints, and MoQ track replacement.

Verification and verdict:

- Add unit, property, and demux/mux round-trip tests plus fuzz targets on
  hostile/truncated bytes (bounded allocations, fail loud on invalid input).
- Run `nix develop --command just ci`, evaluate the draft PR against
  `moq-dev/moq`'s `quest/0.24/kodecs-flv.md` locally via an uncommitted
  `[patch.crates-io]` override, report the real `moq` diff, and pause under PR
  `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging or
  publishing.

## Required

- [Extract codec bitstream parsers needed by kodecs-flv](/quest/m2/moq-mux/flv-codec-parsers.md) - supplies AAC/AV1/VP9 and H.264/Opus config parsing that FLV tags invoke

## Closes

- [#542](https://github.com/moq-dev/kodecs/issues/542)

## Related

- [Add SpsMetadata, layer-aware peek_id, and config helpers to kodecs-h265](/quest/m2/moq-mux/h265-parsers.md) - later H.265 SPS metadata cleanup after `#539`
