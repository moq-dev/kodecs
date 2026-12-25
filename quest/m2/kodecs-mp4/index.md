# [M] Extract MP4/fMP4 sample tables, edit lists, and seekable mp4::Index

## Goal

`kodecs-mp4` resolves MP4/fMP4 sample tables, edit lists, and seekable
`mp4::Index` sample entries directly from borrowed boxes with linear-in-file
memory bounds and no MoQ types.

Non-goals: MoQ broadcast or catalog adapters; streaming fMP4 fragment demuxing
or muxing; regular MP4 file writing.

## Plan

Extract and clean up pure timing and indexing logic from `moq-dev/moq`'s
`rs/moq-mux/src/container/mp4/index.rs` (~1,224 non-test LOC),
`rs/moq-mux/src/container/fmp4/edit.rs` (~156 non-test LOC), and
`rs/moq-mux/src/container/fmp4/sample.rs` (~216 non-test LOC) into `kodecs-mp4`:

- **Remove MoQ coupling**: replace `hang` and `moq_net` types
  (`mp4/index.rs:8,49`, `isobmff.rs:11-54`) with plain `kodecs-mp4` track,
  sample, and timestamp types plus typed errors.
- **Borrowed table resolution & 64-bit box headers**: build `mp4::Index`
  directly from `box-core`'s 32-bit-safe `BoxHeader { kind, size: Option<u64>, header_len: u8 }`
  (eliminating `moq-mux`'s hand-rolled `TopLevel::read` header parser at
  `moq-mux/src/container/mp4/index.rs:220-260` while preserving its top-level
  EOF tolerance for stray `< 8`-byte trailing bytes) and lazy borrowed
  `Stts`/`Stsc`/`Stsz`/`Stss`/`Stco`/`Co64`/`Ctts`/`Elst`/`Trun` views without
  retaining an owned `Moov` AST in memory.
- **Hostile-input bounds**: preserve linear-in-file sample allowance
  (`TooManyFileSamples`), `mdat`-bounds validation (`SampleOutsideMedia`), and
  external-data refusal so malformed or adversarial `moov` tables fail loud
  within linear memory bounds.
- **Edit-list semantics**: preserve leading empty edits, pre-start keyframe
  lead-in cap, and B-frame tail preservation across `mp4::Index` and the shared
  `fmp4` edit/sample helpers.
- **Verification**: add property tests over randomized sample tables and edit
  lists, differential tests comparing resolved sample entries and errors
  against `moq-mux`'s existing MP4 fixtures (`faststart.mp4`, etc.), and an
  `mp4_index` hostile-table fuzz target registered in `.github/workflows/fuzz.yml`
  with `tests/fuzz.rs` replay (covering `TooManyFileSamples`,
  `SampleOutsideMedia`, `co64`/32-bit overflow arithmetic, and adversarial
  `stsc`/`stts`/`ctts`/`elst` tables).

## Required

- [Build zero-copy ISOBMFF box cursor, lazy table views, and >4 GiB writer](/quest/m2/kodecs-mp4/box-core.md) - provides the borrowed box cursor, 64-bit `BoxHeader`, and lazy table views (`SttsView`, `StscView`, `StszView`, `StssView`, `StcoView`, `Co64View`, `CttsView`, `ElstView`, `TrunView`)

## Related

- [#540](https://github.com/moq-dev/kodecs/issues/540)
