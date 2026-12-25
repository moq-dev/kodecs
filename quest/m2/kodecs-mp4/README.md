# Sans-IO ISOBMFF, fMP4/CMAF, and MP4 container engine (kodecs-mp4)

## Goal

A sans-IO `kodecs-mp4` owns bounded zero-copy ISOBMFF box framing plus MP4/CMAF
demux, mux, and indexing without `mp4-atom` or `moq-mux`'s metadata pre-scanner.

Non-goals: exposing a general-purpose low-level `boxes` module replacing
`mp4-atom`; pulling MoQ or `hang` concepts into `kodecs`; publishing to
crates.io before `moq-dev/moq`'s evaluation renders a keep verdict.

## Plan

Imported from [#540](https://github.com/moq-dev/kodecs/issues/540) (building on
`moq-dev/moq#13793` and paired with `moq-dev/moq`'s
`quest/0.24/kodecs-mp4.md`).

`kodecs-mp4` ports battle-tested ISOBMFF field logic and fixtures from
`kixelated/mp4-atom` v0.18.0 (`MIT OR Apache-2.0`) onto a clean-sheet zero-copy
box cursor with lazy borrowed table views, explicit >4 GiB box sizing, and
streaming `mdat` reads and writes. Dropping `mp4-atom`'s owned `Any` AST, I/O
traits, and unused box families lets hostile-input bounds hold by construction,
structurally eliminating `moq-mux`'s 621-line `fmp4/metadata.rs` shadow
pre-scanner.

The public API stays focused on the high-level sans-IO engine
(`fmp4::{Demux, Mux}`, `mp4::{Index, Writer}`) plus minimal typed init and
fragment inspection helpers needed by `hang` and `moq-hls`. Internal box layout
remains private, and sample entries keep raw codec configuration bytes so
per-codec parsers stay in sibling `kodecs-*` crates
([#543](https://github.com/moq-dev/kodecs/issues/543)).

Keep `kodecs-mp4` excluded in `.release-plz.toml` with `release = false` (not
`Cargo.toml`'s `publish = false`, per `.release-plz.toml`) while building the
crate so `.github/workflows/release.yml` does not attempt to publish an
unregistered crate prematurely. Per `AGENTS.md`, evaluate the finished crate in
`moq-dev/moq` through an uncommitted `[patch.crates-io]` / local path override
(~12,300 non-test LOC extracted: `fmp4` ~8,130, `mp4`/`mp4.rs`/`isobmff.rs`
~4,205) and follow `.release-plz.toml`'s first-release procedure only on `moq`'s
keep verdict.
