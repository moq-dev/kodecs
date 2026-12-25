# [M] Extract pure VP8, FLAC, and CEA-608 parsers

## Goal

`kodecs` parses VP8, FLAC, and CEA-608 configs, frame headers, and captions
without MoQ types, so `kodecs-mkv`, caption consumers, and `moq` share one
tested implementation.

## Plan

Imported from [#543](https://github.com/moq-dev/kodecs/issues/543) (parallel
slice covering standalone format crates that `kodecs-flv` does not use).

Settled (2026-12-25, maintainer, `/quest-import` of
[#543](https://github.com/moq-dev/kodecs/issues/543)):

- ✅ Extract the remaining pure codec and caption parsers as **one crate per
  codec/format** (rejected: one shared parser crate; AAC/AV1 subset only;
  closing until `hang-media-core`).
- ✅ Evaluate each new crate against `moq-dev/moq` via an uncommitted
  `[patch.crates-io]` override before merging or publishing to crates.io,
  following the draft-PR keep/drop gate in [README.md](/quest/m2/moq-mux/README.md)
  (rejected: publishing to crates.io before `moq`'s verdict).

Scope (new single-format crates; pure sans-IO Rust with plain Rust types and no
MoQ or `hang` types):

- **VP8** (`kodecs-vp8`): VP8 frame header and config helpers from
  `moq-mux/src/codec/`.
- **FLAC** (`kodecs-flac`): metadata block (`STREAMINFO`) and frame header
  parsing from `moq-mux/src/codec/flac/mod.rs` (~193 non-test LOC).
- **CEA-608** (`kodecs-cea608`): closed-caption byte-pair/field parsing from
  `moq-mux/src/codec/cea608.rs` (~425 non-test LOC).

Non-goals (stay in `moq`):

- MoQ caption/track routing, `hang` catalog helpers (`color.rs:9`,
  `spatial.rs:8`), and full audio/video decoders or encoders.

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

- [#543](https://github.com/moq-dev/kodecs/issues/543) - remaining standalone format crates not required by the `kodecs-flv` pilot
