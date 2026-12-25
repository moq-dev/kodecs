# [L] Extract sans-IO kodecs-mkv

## Goal

A sans-IO `kodecs-mkv` demuxes and muxes live and file Matroska/WebM with
bounded memory, streaming each block's payload as it arrives.

## Plan

Imported from [#541](https://github.com/moq-dev/kodecs/issues/541).

Settled (2026-12-25, maintainer, `/quest-import` of
[#541](https://github.com/moq-dev/kodecs/issues/541)):

- ✅ Build `kodecs-mkv` in `kodecs`, evaluate it against `moq-dev/moq`'s
  `quest/0.24/kodecs-mkv.md` via an uncommitted `[patch.crates-io]` override
  before merging or publishing (following the draft-PR keep/drop gate in
  [README.md](/quest/m2/moq-mux/README.md)), and publish `kodecs-mkv` to
  crates.io only after `moq`'s keep verdict (rejected: publishing before
  `moq`'s verdict).

Scope and design:

- **Streaming redesign (not a raw file move)**: `moq-mux/src/container/mkv`
  (~4,040 non-test LOC: `import.rs` 1,840, `export.rs` 1,353, `ebml.rs` 435,
  `hvcc.rs` 166) streams a block into a MoQ frame before the block finishes
  (`import.rs:16,208,222,355`). The sans-IO demuxer API must emit incremental
  `Start` / `Data` / `End` block payload events as bytes arrive rather than
  buffering whole frames, avoiding added latency and unbounded memory.
- **Drop `ebml-iterable` and `webm-iterable`**: `ebml.rs` already has a pure
  incremental EBML reader with no MoQ references, and `import.rs` uses
  `ebml-iterable` / `webm-iterable` mostly for element definitions. Define the
  needed Matroska/WebM element IDs and types directly in `kodecs-mkv` instead of
  carrying those third-party dependencies into `kodecs`.
- **H.265 handling ahead of `#539`**: use `kodecs-h265`'s existing public API
  and keep `hvcc` parsing self-contained until
  [h265-parsers.md](/quest/m2/moq-mux/h265-parsers.md) lands after
  [#539](https://github.com/moq-dev/kodecs/issues/539), so `kodecs-mkv` does not
  stall behind `#539`.
- **Explicit memory bounds**: replace the cross-container dependency on fMP4's
  `MAX_HELD_BYTES` (`import.rs:15`) with explicit bounded configuration on
  `kodecs-mkv` so hostile EBML sizes and unclosed clusters fail loud.
- **Audit and port recent `moq` fixes**: `moq-mux/src/container/mkv` has high
  churn (46 commits since 2026-11-24). Audit and deliberately port fixes from
  recent `moq` commits and pending quests (`mux-container-flip.md`,
  `cli-export-mkv-flv-from-start.md`) before evaluating against `moq`.

Non-goals (stay in `moq`):

- MoQ broadcast/track wiring, `hang` catalog mapping, and MoQ-specific codec
  splitters/importers.

Verification and verdict:

- Add unit, property, and streaming/file round-trip tests (including
  incremental chunk/byte feeding to verify `Start`/`Data`/`End` payload
  delivery) plus fuzz targets on hostile EBML/Matroska bytes.
- Run `nix develop --command just ci`, evaluate the draft PR against
  `moq-dev/moq`'s `quest/0.24/kodecs-mkv.md` locally via an uncommitted
  `[patch.crates-io]` override, report the real `moq` diff, and pause under PR
  `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging or
  publishing.

## Required

- [Extract codec bitstream parsers needed by kodecs-flv](/quest/m2/moq-mux/flv-codec-parsers.md) - supplies AAC/AV1/VP9 and H.264/Opus config parsers for Matroska/WebM tracks
- [Extract pure VP8, FLAC, and CEA-608 parsers](/quest/m2/moq-mux/other-codec-parsers.md) - supplies VP8 and FLAC config parsers for Matroska/WebM tracks

## Closes

- [#541](https://github.com/moq-dev/kodecs/issues/541)

## Related

- [Extract sans-IO kodecs-flv](/quest/m2/moq-mux/kodecs-flv.md) - pilot container establishing the sans-IO extraction and `[patch.crates-io]` evaluation pattern
- [Add SpsMetadata, layer-aware peek_id, and config helpers to kodecs-h265](/quest/m2/moq-mux/h265-parsers.md) - later H.265 SPS metadata and `hvcC` consolidation after `#539`
