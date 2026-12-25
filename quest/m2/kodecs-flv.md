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
  uncommitted `[patch.crates-io]` override in a draft PR before merging or
  publishing (never merging ahead of the verdict since `.github/workflows/release.yml`
  publishes on push to `main`), and publish `kodecs-flv` (currently unclaimed on
  crates.io) only after `moq`'s keep verdict (rejected: publishing before
  `moq`'s verdict).

Decided 2026-12-25 (afk, `/quest-afk` backlog pruning):

- ✅ Decouple `kodecs-flv` from the dropped `#543` micro-parser crates by
  exposing raw codec sequence-header bytes cleanly (matching
  [kodecs-mp4/box-core](/quest/m2/kodecs-mp4/box-core.md) and `kodecs-mpegts`)
  and using existing `kodecs-h264`, `kodecs-h265`, and `kodecs-opus` where
  helpful (rejected: blocking the pilot on creating separate `kodecs-aac`/`av1`/`vp9`
  parser crates).

Scope and design:

- **Pilot container**: smallest `moq-mux` container (~3,121 non-test LOC in
  `moq-mux/src/container/flv`). Expose raw codec sequence-header bytes on
  demuxed/muxed FLV tags (so `moq-mux` keeps its own AAC/AV1/VP9 config parsing
  without extra micro-crates), and use `kodecs-h264` / `kodecs-h265`'s existing
  public API where helpful without modifying hand-written `kodecs-h265` ahead of
  [#539](https://github.com/moq-dev/kodecs/issues/539).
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

## Closes

- [#542](https://github.com/moq-dev/kodecs/issues/542)

## Related

- [kodecs-mp4 box core](/quest/m2/kodecs-mp4/box-core.md) - sibling sans-IO container extraction keeping raw codec config bytes
- [moq-dev/moq#13816](https://github.com/moq-dev/moq/issues/13816) - aligns `moq-dev/moq`'s `quest/0.24/kodecs-flv.md` wait with `[patch.crates-io]` evaluation
