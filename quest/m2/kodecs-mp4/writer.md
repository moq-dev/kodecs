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

Settled (2026-12-25, maintainer, `/quest-plan` — delegated after `mp4-atom`
v0.18.0 safety, API, and DX audit):

- ✅ Follow `kodecs`'s `dx-and-demos` docs and packaging conventions inside
  `writer.md` ahead of publish—crate-level `//!` rustdoc + clean
  `kodecs-mp4/README.md` compiled via `ReadmeDoctests`, runnable `examples/`,
  one-line export docs, `#[doc(hidden)] pub mod fuzz`, complete crates.io
  metadata + `exclude`, and updating root `README.md` + root `llms.txt` on
  publish—without adding a separate per-crate `llms.txt` or a no-op
  `[package.metadata.docs.rs]` with `all-features = true` (rejected:
  `#![doc = include_str!("../README.md")]` which breaks GitHub/crates.io
  rendering; per-crate `kodecs-mp4/llms.txt`; adding a 5th docs-only blocking
  quest).

Implementation and evaluation:

- **Regular MP4 writer**: implement pure regular MP4 recording writing, both
  chapter representations (Nero `chpl` box in `moov` and the QuickTime chapter
  text track referenced via `tref`/`chap`, which AVFoundation reads and repair
  validates), and unfinished-recording repair as proven `#![total]` /
  `#![never_panics]` native Rattle `.rt` modules behind `kodecs-mp4`'s thin
  Rust shell (extracting the semantics from `moq-dev/moq`'s
  `rs/moq-mux/src/container/mp4.rs` and `rs/moq-mux/src/container/mp4/import.rs`,
  ~2,980 non-test LOC minus MoQ adapters, into `kodecs-mp4::mp4::Writer`).
  Exercise `box-core`'s >4 GiB extended-size box headers and streaming `mdat`
  layout so large recordings never buffer whole files or overflow 32-bit box
  sizes.
- **Writer verification**: prove the `.rt` modules via `snek` on x86-64 Linux,
  add unit and property tests covering both chapter representations (`chpl` and
  `tref`/`chap` text track), unfinished-recording repair, `co64` chunk offsets,
  and >4 GiB layout/header transitions, round-tripping recorded outputs through
  `mp4::Index`, and verify the packed `.crate` archive builds and passes tests
  offline with plain `cargo` and no `snek`.
- **Cold-start docs, examples, and crates.io/`docs.rs` polish**:
  - Put crate-level rustdoc in `kodecs-mp4/src/lib.rs` (`//!`)—explicitly
    stating what Rattle proves about MIR (64-bit `core`/`alloc`) versus what is
    tested only (`mir2rs`, its isolated generated runtime, thin Rust shell, and
    fuzz/differential suites)—with one plain doc line on every public export and
    zero `ignore` doc blocks (passing `RUSTDOCFLAGS="-D warnings" cargo doc` and
    `just lint`).
  - Write a clean GitHub/crates.io `kodecs-mp4/README.md` covering positioning,
    explicit non-goals (private boxes, raw codec config bytes, sans-IO),
    quick-start snippets (`fmp4::Demux`, `fmp4::Mux`, `mp4::Index`,
    `mp4::Writer`), and cold-start invariants/traps (streaming `mdat` event
    lifecycle, `trun` flag exclusivity, >4 GiB `Writer` flow, `esds` raw
    `AudioSpecificConfig` bytes), and compile/run every README snippet via
    `#[cfg(doctest)] #[doc = include_str!("../README.md")] struct ReadmeDoctests;`
    in `src/lib.rs`.
  - Add a self-contained runnable example under `kodecs-mp4/examples/`
    exercising end-to-end fMP4 `Mux -> Demux` and regular MP4 `Writer -> Index`
    round-trips (verified by `cargo run -p kodecs-mp4 --example ...` and
    `just ci`).
  - Complete `kodecs-mp4/Cargo.toml` crates.io metadata (`readme = "README.md"`,
    `keywords`, `categories = ["multimedia", "parser-implementations", "encoding"]`,
    `authors`, `exclude` pruning local `clippy.toml` and non-library files;
    omit `[package.metadata.docs.rs]` unless default-off feature gates need
    `doc_cfg`, never setting `all-features = true` so `fuzz` stays off
    `docs.rs`). Verify `cargo sort --workspace --check`,
    `cargo package -p kodecs-mp4 --list --allow-dirty`, and that unpacking the
    materialized `.crate` builds and passes tests offline with plain `cargo`
    and no `snek`.
- **Downstream `[patch.crates-io]` keep/drop evaluation**: run `moq-dev/moq`'s
  evaluation (`quest/0.24/kodecs-mp4.md`) via an uncommitted local
  `[patch.crates-io]` / path override:
  - Rewire `moq-mux/src/container/{fmp4,mp4,isobmff}` (and `hang`/`moq-hls`
    init inspection helpers where applicable) onto `kodecs-mp4`, removing
    `mp4-atom` usage from those modules.
  - Delete `moq-mux/src/container/fmp4/metadata.rs`.
  - Measure the remaining `mp4-atom` dependency surface in `moq-mux`
    (`rs/moq-mux/src/codec/{h264,h265,av1,vp8,vp9}` and
    `rs/moq-mux/src/container/mkv/import.rs`); do not block this evaluation on
    deleting the `mp4-atom` crate dependency from `moq-mux/Cargo.toml`.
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
  `.release-plz.toml`, add `kodecs-mp4` to root `README.md` and root `llms.txt`
  (if `/quest/m2/dx-and-demos/docs-and-examples.md` has landed, keeping
  `just lint`'s `llms.txt` check green), and add `kodecs-mp4` to `just clippy`'s
  `wasm32-unknown-unknown` check (if
  `/quest/m2/dx-and-demos/wasm32-compile-gate.md` has landed). On a drop
  verdict, stop before publishing and report findings.

## Hosts

- linux - `just ci` and Rattle proof checks run on Linux
- x86_64 - proving edits to Rattle `.rt` sources requires x86-64 Linux (`azure-x64`)

## Required

- [Extract MP4/fMP4 sample tables, edit lists, and seekable mp4::Index](/quest/m2/kodecs-mp4/index.md) - provides `mp4::Index` for round-trip verification and shared sample/edit helpers
- [Extract streaming sans-IO fMP4/CMAF Demux and Mux](/quest/m2/kodecs-mp4/fmp4.md) - completes the `fmp4` engine required before running `moq-dev/moq`'s full evaluation

## Closes

- [#540](https://github.com/moq-dev/kodecs/issues/540)

## Related

- [Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples](/quest/m2/dx-and-demos/docs-and-examples.md) - shared `ReadmeDoctests`, `examples/`, and root `llms.txt` conventions
- [Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs](/quest/m2/dx-and-demos/registry-and-docsrs-polish.md) - shared `#[doc(hidden)]`, crates.io metadata, and `docs.rs` policy
- [Gate wasm32-unknown-unknown compilation for pure-Rust codecs](/quest/m2/dx-and-demos/wasm32-compile-gate.md) - add `kodecs-mp4` to the `wasm32` compile gate once landed
