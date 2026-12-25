# [M] Build zero-copy ISOBMFF box cursor, lazy table views, and >4 GiB writer

## Goal

`kodecs-mp4` provides a zero-copy, depth- and cycle-bounded ISOBMFF box cursor,
lazy table views, and >4 GiB-capable box writer ported from `kixelated/mp4-atom`
without `Any`, I/O traits, or unused box families.

Non-goals: exposing a general-purpose public `boxes` module replacing
`mp4-atom`; duplicating per-codec configuration parsers owned by sibling
`kodecs-*` crates; adding async or `std::io` traits; publishing to crates.io.

## Plan

Settled (2026-12-25, maintainer, `/quest-import` + brainstorm on
[#540](https://github.com/moq-dev/kodecs/issues/540), building on
`moq-dev/moq#13793`):

- ✅ Fork `mp4-atom` into `kodecs-mp4` using a clean-sheet zero-copy box cursor
  and lazy borrowed table views—porting battle-tested field logic and fixtures
  from `kixelated/mp4-atom` v0.18.0 (`MIT OR Apache-2.0`), dropping `Any`, I/O
  traits, HEIF, and iTunes bloat, fixing >4 GiB box encoding, and structurally
  eliminating `moq-mux`'s 621-line `fmp4/metadata.rs` shadow pre-scanner
  (rejected: keeping `mp4-atom`'s owned `Any` struct tree; running a throwaway
  comparison spike first; wrapping external `mp4-atom`).
- ✅ Keep `kodecs-mp4`'s public API focused on the high-level sans-IO MP4/fMP4
  engine plus minimal typed init/fragment inspection helpers for `hang` and
  `moq-hls`, keeping internal box layout private (rejected: exposing a full
  general-purpose low-level `boxes` module replacing `mp4-atom` directly).

Implementation:

- **Workspace crate & licensing**: add `kodecs-mp4` to root `Cargo.toml`
  (`members` and `default-members`) inheriting workspace `edition`, `license`
  (`MIT OR Apache-2.0`), `repository`, `rust-version`, and `lints`, preserving
  upstream copyright and license notices from `kixelated/mp4-atom` v0.18.0. Add
  a `[[package]]` entry for `kodecs-mp4` with `release = false` in
  `.release-plz.toml` (not `publish = false` in `Cargo.toml`, per
  `.release-plz.toml`, since Trusted Publishing cannot create a crate and
  `publish = false` also blocks the manual first publish).
- **Drop `mp4-atom` bloat**: delete `Any` (~150 variants, ~25 KB debug stack
  frames at `mp4-atom/src/atom.rs:20`, `thread_local! DEPTH`),
  `ReadFrom`/`ReadUntil`/`ReadAtom`/`WriteTo`, `tokio`, `serde`, `num`,
  `pastey`, `derive_more`, `tracing`, custom `Buf`/`BufMut`, HEIF/AVIF
  still-image boxes (`pitm`/`iloc`/`iinf`/`iprp`/`ipco`/`ipma`/`iref`/`idat`,
  etc.), iTunes `ilst` tags, and niche entries
  (`uncv`/`mebx`/`evte`/`samr`/`camm`/`urim`/`ainf`/`prft`/`mfra`/`senc`/`subs`/
  `cslg`/`sbgp`/`sgpd`).
- **Focused box set & zero-alloc skipping**: keep only the ~35–45 ISOBMFF boxes
  needed by media, captions/subtitles (`wvtt`/`tx3g`/`metx`/`stpp`), chapters
  (`chpl` and QuickTime `tref`/`chap`), and spatial metadata (`st3d`/`sv3d`).
  Skip unknown boxes by header offset with zero allocation (never
  `Any::Unknown(FourCC, Vec<u8>)`).
- **Bounded zero-copy cursor & lazy views**:
  - Implement a flat, depth- and cycle-bounded `BoxRef<'a> { kind, body: &'a [u8] }`
    cursor with explicit nesting bounds (no `thread_local!`).
  - Provide lazy borrowed table views (`TrunView<'a>`, `SttsView<'a>`,
    `StscView<'a>`, `StszView<'a>`, `StcoView<'a>`, `CttsView<'a>`) that check
    byte bounds up front and iterate on demand so hostile counts never allocate
    proportionally to untrusted fields.
  - Keep sample entries carrying raw codec configuration bytes rather than
    duplicating `Avcc`/`Hvcc`/`Dops`/`Av1c`/`VpcC`/`Dfla`/`Esds` parsers owned
    by [#543](https://github.com/moq-dev/kodecs/issues/543)'s per-codec
    `kodecs-*` crates.
- **>4 GiB-capable box writer**: replace `mp4-atom`'s 4-byte placeholder
  patching (`buf.rs:107-122`, 4 GiB TODO at `atom.rs:64`) with explicit size
  computation, 64-bit extended-size (`largesize`) headers, and streaming `mdat`
  writes (no `Mdat { data: Vec<u8> }`).
- **Minimal public inspection helpers**: keep internal box types private,
  exposing only the minimal typed init/fragment header helpers needed by `hang`
  (`fmp4::Wire::from_init`, `msf::consumer::cmaf_moov`) and `moq-hls`.
- **Verification**: port `kixelated/mp4-atom` fixtures, add round-trip property
  tests, add a hostile-input fuzz target ported from `moq-mux`'s
  `fmp4/metadata.rs` attack vectors, and add >4 GiB extended-size header/layout
  tests.

## Related

- [#540](https://github.com/moq-dev/kodecs/issues/540)
- [#543](https://github.com/moq-dev/kodecs/issues/543) - per-codec config parsers (`Avcc`/`Hvcc`/`Dops`/`Av1c`/`VpcC`/`Dfla`/`Esds`) kept out of `kodecs-mp4`
