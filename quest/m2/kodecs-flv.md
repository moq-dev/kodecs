# [M] Extract sans-IO kodecs-flv

## Goal

A proven native Rattle sans-IO `kodecs-flv` reads and writes FLV files and
bare tag bodies, including enhanced RTMP, behind a thin Rust API shell so RTMP
and FLV share one parser without synthesizing a file, while crates.io tarballs
build offline with plain `cargo` and no `snek`.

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

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Write `kodecs-flv` in native Rattle via `snek` (gated on
  [kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md) for the shared
  `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs`
  materialization) with proven `#![total]` / `#![never_panics]` `.rt` modules
  behind a thin Rust API shell and plain `.rs` materialized in crates.io
  tarballs (rejected: writing `kodecs-flv` in handwritten Rust first and
  porting it later).

Scope and design:

- **Native Rattle container core**: smallest `moq-mux` container (~3,121
  non-test LOC in `moq-mux/src/container/flv`). Implement FLV file framing,
  `PreviousTagSize` checks, bare audio/video/script tag bodies, and enhanced
  RTMP tag parsing/serialization as proven `#![total]` / `#![never_panics]`
  `.rt` modules (zero `unsafe` in `.rt`; `targets = ["host", "asan", "wasm32",
  "armv7"]` in `snek.toml`) wrapped by thin Rust API shell modules guarded with
  per-module `#[forbid(unsafe_code)]` alongside the isolated generated `mir2rs`
  runtime (unless the runtime lives in a separate crate; document the Rattle
  MIR-proven vs tested trust boundary in `kodecs-flv/README.md` and `src/lib.rs`).
  Expose raw codec sequence-header bytes on demuxed/muxed FLV tags (so
  `moq-mux` keeps its own AAC/AV1/VP9 config parsing without extra
  micro-crates), and use `kodecs-h264` / `kodecs-h265`'s public APIs where
  helpful. If `kodecs-rtmp`'s Rattle port has landed, check whether script-tag
  AMF0 parsing can share `kodecs_rtmp`'s Rattle AMF0 module without creating a
  heavy crate dependency.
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

- Prove `.rt` modules via `snek` on x86-64 Linux, add unit, property, and
  demux/mux round-trip tests plus fuzz targets on hostile/truncated bytes
  (bounded allocations, fail loud on invalid input), and verify that unpacking
  the packed `.crate` archive builds and passes tests offline with plain
  `cargo` and no `snek`.
- Run `nix develop --command just ci`, evaluate the draft PR against
  `moq-dev/moq`'s `quest/0.24/kodecs-flv.md` locally via an uncommitted
  `[patch.crates-io]` override, report the real `moq` diff, and pause under PR
  `## Waiting` for a `Maintainer:` keep/revise/drop verdict before merging or
  publishing.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - establishes the shared `snek` toolchain, R2 MIR fetch/upload, and offline crates.io `.rs` materialization

## Closes

- [#542](https://github.com/moq-dev/kodecs/issues/542)

## Related

- [kodecs-mp4 box core](/quest/m2/kodecs-mp4/box-core.md) - sibling native Rattle sans-IO container extraction keeping raw codec config bytes
- [Port kodecs-rtmp wire layer and session state machines to native Rattle](/quest/m2/rattle-port/kodecs-rtmp.md) - sibling Rattle port sharing FLV tag / AMF0 script-tag concepts
- [moq-dev/moq#13816](https://github.com/moq-dev/moq/issues/13816) - aligns `moq-dev/moq`'s `quest/0.24/kodecs-flv.md` wait with `[patch.crates-io]` evaluation
