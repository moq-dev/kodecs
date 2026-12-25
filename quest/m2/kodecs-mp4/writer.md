# [M] Extract MP4 Writer, run moq [patch.crates-io] evaluation, and publish on keep

## Goal

`kodecs-mp4` writes regular MP4 recordings (including >4 GiB files, chapters,
and unfinished-recording repair) and passes `[patch.crates-io]` keep/drop
evaluation in `moq-dev/moq` before publishing `kodecs-mp4` to crates.io.

Non-goals: landing the uncommitted `[patch.crates-io]` / local path override in
`moq-dev/moq`; publishing `kodecs-mp4` to crates.io without a keep verdict from
`moq-dev/moq`'s evaluation.

## Plan

Settled (2026-12-25, maintainer, `/quest-import` + brainstorm on
[#540](https://github.com/moq-dev/kodecs/issues/540)):

- ✅ Split `kodecs-mp4` into four quests (`box-core`, `index`, `fmp4`, `writer`)
  and evaluate via an uncommitted `[patch.crates-io]` override against
  `moq-dev/moq` before publishing to crates.io only on `moq`'s keep verdict
  (rejected: planning only the box core first; dropping
  [#540](https://github.com/moq-dev/kodecs/issues/540); publishing before
  `moq`'s verdict).

Implementation and evaluation:

- **Regular MP4 writer**: extract pure regular MP4 recording writing, both
  chapter representations (Nero `chpl` box in `moov` and the QuickTime chapter
  text track referenced via `tref`/`chap`, which AVFoundation reads and repair
  validates), and unfinished-recording repair from `moq-dev/moq`'s
  `rs/moq-mux/src/container/mp4.rs` and `rs/moq-mux/src/container/mp4/import.rs`
  (~2,980 non-test LOC minus MoQ adapters) into `kodecs-mp4::mp4::Writer`.
  Exercise `box-core`'s >4 GiB extended-size box headers and streaming `mdat`
  layout so large recordings never buffer whole files or overflow 32-bit box
  sizes.
- **Writer verification**: add unit and property tests covering both chapter
  representations (`chpl` and `tref`/`chap` text track), unfinished-recording
  repair, `co64` chunk offsets, and >4 GiB layout/header transitions,
  round-tripping recorded outputs through `mp4::Index`.
- **Downstream `[patch.crates-io]` keep/drop evaluation**: run `moq-dev/moq`'s
  evaluation (`quest/0.24/kodecs-mp4.md`) via an uncommitted local
  `[patch.crates-io]` / path override:
  - Rewire `moq-mux/src/container/{fmp4,mp4,isobmff}` (and `hang`/`moq-hls`
    init inspection helpers where applicable) onto `kodecs-mp4`, removing
    `mp4-atom` usage from those modules.
  - Delete `moq-mux/src/container/fmp4/metadata.rs`.
  - Measure the remaining `mp4-atom` dependency surface in `moq-mux`
    (`rs/moq-mux/src/codec/{h264,h265,av1,vp8,vp9}` and
    `rs/moq-mux/src/container/mkv/import.rs`), which stays on `mp4-atom` until
    [#543](https://github.com/moq-dev/kodecs/issues/543) migrates their codec
    config parsers; do not block this evaluation on deleting the `mp4-atom`
    crate dependency from `moq-mux/Cargo.toml`.
  - Compare before/after non-test LOC, compile time, `moq-mux` / `moq-hls` /
    `moq-cli` test and fuzz parity, and `just bench` (`containers`, `export`).
  - Note: `moq-dev/moq`'s `quest/0.24/kodecs-mp4.md` `## Waiting` item currently
    blocks on a published crates.io release and needs rewording in `moq` to
    allow `[patch.crates-io]` evaluation ahead of publish.
- **Publish only on keep verdict**: once `moq-dev/moq`'s evaluation produces a
  keep verdict, follow `.release-plz.toml`'s first-release procedure—keep
  `release = false` in `.release-plz.toml` while landing `writer`, have the
  maintainer manually publish `kodecs-mp4` from the landed tree with a
  short-lived token, tag that commit `kodecs-mp4-v<version>`, configure
  crates.io Trusted Publishing (`moq-dev/kodecs`, workflow `release.yml`,
  environment `publish`), and then remove the `release = false` entry from
  `.release-plz.toml` and add `kodecs-mp4` to root `README.md`. On a drop
  verdict, stop before publishing and report findings.

## Required

- [Extract MP4/fMP4 sample tables, edit lists, and seekable mp4::Index](/quest/m2/kodecs-mp4/index.md) - provides `mp4::Index` for round-trip verification and shared sample/edit helpers
- [Extract streaming sans-IO fMP4/CMAF Demux and Mux](/quest/m2/kodecs-mp4/fmp4.md) - completes the `fmp4` engine required before running `moq-dev/moq`'s full evaluation

## Closes

- [#540](https://github.com/moq-dev/kodecs/issues/540)

## Related

- [#543](https://github.com/moq-dev/kodecs/issues/543) - migrates `moq-mux`'s remaining `mp4-atom` codec config and `mkv` callers so the `mp4-atom` dependency can be dropped afterward
