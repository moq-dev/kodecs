# [S] Add SpsMetadata, layer-aware peek_id, and config helpers to kodecs-h265

## Goal

`kodecs-h265` exposes `SpsMetadata::parse`, `nuh_layer_id`-aware `Sps::peek_id`,
and pure H.265 config helpers after Rattle graduation so `moq-mux`, `moq-video`,
and `kodecs` containers stop double-parsing SPSs or re-implementing `peek_id`.

## Plan

Imported from [#543](https://github.com/moq-dev/kodecs/issues/543) (final slice;
gated on [#539](https://github.com/moq-dev/kodecs/issues/539) per the settled
decision in
[h264-streaming-slice-header.md](/quest/m1/h264-streaming-slice-header.md) to
leave hand-written `kodecs-h265` untouched ahead of Rattle graduation).

Scope:

- Add `SpsMetadata::parse` (`vui: Result<Option<Vui>, Error>`, mirroring
  `kodecs_h264::SpsMetadata`) and `nuh_layer_id`-aware `Sps::peek_id` on the
  Rattle-graduated `kodecs-h265` crate so
  `moq-mux/src/codec/h265/sps.rs:80-83,189-225` and
  `moq-video/src/decode/backend/reorder.rs:85-87` stop double-parsing SPSs
  (`Sps::parse` then `Sps::parse_without_vui`) or re-implementing `peek_id`.
- Move remaining pure H.265 parameter-set and `hvcC` config helpers from
  `moq-mux` into `kodecs-h265` (keeping MoQ-coupled splitters such as
  `h265/split.rs:40` in `moq`), and switch `kodecs-flv`/`kodecs-mkv` onto them
  if already landed.

Verification and verdict:

- Add unit and fuzz coverage on hostile SPSs (corrupt VUI, non-zero
  `nuh_layer_id`) and run `nix develop --command just ci` (including Rattle
  proof checks).
- Evaluate the draft PR against `moq-dev/moq` locally via an uncommitted
  `[patch.crates-io]` override, report the real `moq` diff, and pause under PR
  `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging
  (following [README.md](/quest/m2/moq-mux/README.md)).

## Waiting

- moq-dev/kodecs: [graduate `kodecs-h265` and `rbsp` from `rattle2` as native Rattle](https://github.com/moq-dev/kodecs/issues/539). Clear once `#539` lands on `main` (check with `gh issue view -R moq-dev/kodecs 539 --json state`).

## Required

- [Extract codec bitstream parsers needed by kodecs-flv](/quest/m2/moq-mux/flv-codec-parsers.md) - completes the FLV-required parser crates so this final slice closes `#543` only when all `#543` work is done
- [Extract pure VP8, FLAC, and CEA-608 parsers](/quest/m2/moq-mux/other-codec-parsers.md) - completes the remaining standalone format crates so this final slice closes `#543` only when all `#543` work is done

## Closes

- [#543](https://github.com/moq-dev/kodecs/issues/543)

## Related

- [Parse H.264 slice headers zero-alloc via streaming EBSP reader and drop VA-API double-framing](/quest/m1/h264-streaming-slice-header.md) - settles leaving hand-written `kodecs-h265` untouched ahead of `#539`
