# [M] Make kodecs-mp4 fail-closed on errors, consume on finish, and type Mux inputs

## Goal

Eliminate caller misuse traps across `kodecs-mp4`'s `fmp4` and `mp4` modules
before `moq-dev/moq` adopts it: unpoisoned post-error reuse of `fmp4::Demux` and
`fmp4::Stream`, non-consuming `finish(&self)` allowing post-EOF reuse of
`fmp4::Demux`/`fmp4::Stream`, error-prone `Stream::metadata(&self)` borrow
timing, raw `brands: &[u8]` slices, redundant `Input::size`, mutually exclusive
`Run::first_flags` vs per-sample flags, and invalid `InitTrack` fields.

Non-goals: adding encryption/CENC support, changing container box layouts or
`mp4_atom` compatibility output, or rewriting the proven Rattle box/timeline
cores.

## Plan

Decided 2026-12-28 (afk, /quest-afk):

- ✅ **Poison `fmp4::Demux` and `fmp4::Stream` fail-closed on any error**
  (wrapping `Option<api::Stream>` as `mp4::Writer` and `mp4::Repair` already
  do), closing the real bug where `stream.rt:568-601` mutates `head`/`offset`
  before returning `Err` while `Demux` and `Stream` remained callable despite
  documenting `Discard the reader on error` (rejected: leaving error disposal to
  caller discipline).
- ✅ **Make `finish(self)` consume `self` on `fmp4::Demux` and `fmp4::Stream`
  (matching `mp4::Indexer::finish(self)`), while keeping `mp4::Writer::finish(&self, chapters)`
  and `mp4::Repair::finish(&self, chapters)` borrowing `&self` and marking
  `mp4::Finish` and `Writer::{new, fragment}` outputs `#[must_use]`**: `Demux`
  and `Stream` perform pure EOF checks with no extra caller input, whereas
  `Writer::finish` and `Repair::finish` validate caller-supplied chapters
  (`<= 255` surviving chapters, `<= 255`-byte surviving titles; explicitly
  tested for retry in `kodecs-mp4/src/mp4/recording/test.rs:322-335`) and
  compute a pure write plan without mutating state, so borrowing `&self` lets
  callers adjust rejected chapters or retry after an I/O failure without losing
  the recording index (rejected: consuming `Writer`/`Repair` on `finish` and
  dropping the index on `TooLarge(chpl)`; introducing a separate `FinishError`
  type that breaks `kodecs_mp4::Result<T>`).
- ✅ **Carry metadata directly in `fmp4::Signal::Init(&[u8])` /
  `Signal::Fragment(&[u8])`** (borrowing `&mut self` from `Stream::step`),
  removing the separate `Stream::metadata(&self)` accessor that silently returns
  stale bytes if called outside the exact `Init`/`Fragment` step (rejected:
  keeping `Stream::metadata(&self)` with a prose "before stepping again" rule).
- ✅ **Make `fmp4::Mux::init`, `InitTrack`, `Input`, and `Run` valid by
  construction**:
  - Replace raw `brands: &[u8]` in `Mux::init` with a typed `Brands<'a>`
    (`major: FourCC`, `minor: u32`, `compatible: &'a [FourCC]`), making
    misaligned or short `ftyp` byte slices unrepresentable.
  - Move `width: u16` / `height: u16` onto `TrackKind::Video { width, height }`
    and type `InitTrack::{id, timescale}` as `NonZeroU32` (making audio tracks
    with pixel dimensions and zero track IDs/timescales unrepresentable).
  - Remove redundant `Input::size: Option<u32>` (always deriving length from
    `data.len()` and using an explicit `explicit_sizes: bool` or typed column
    config on `Run` when emitting `trun` size flags vs `trex`/`tfhd` default
    size), and replace `Run::first_flags: Option<u32>` + per-sample
    `Input::flags: Option<u32>` with a mutually-exclusive `RunFlags` /
    per-sample representation so conflicting first-sample and per-sample flags
    cannot be represented at compile time.

### Implementation steps

1. **Fail-closed `fmp4::Stream`/`Demux` and consuming `fmp4` `finish(self)` (`kodecs-mp4/src/fmp4/{mod,demux}.rs`, `src/mp4/recording.rs`)**:
   - Store `Option<api::Stream>` in `fmp4::Stream` and `fmp4::Demux`, taking on
     `step`/`push` and restoring only on `Ok` (returning a poisoned/EOF error on
     reuse after error, matching `mp4::Writer` and `mp4::Repair`).
   - Change `Demux::finish(self)` and `Stream::finish(self)` to take `self` by
     value; keep `Writer::finish(&self, chapters)` and
     `Repair::finish(&self, chapters)` borrowing `&self` (preserving chapter
     retryability), and mark `mp4::Finish` `#[must_use]`.
   - Change `Signal<'a>` so `Signal::Init(&'a [u8])` and `Signal::Fragment(&'a [u8])`
     borrow the metadata directly from `Stream::step(&mut self, input)` and
     remove `Stream::metadata(&self)`.

2. **Valid-by-construction `fmp4::Mux` types (`kodecs-mp4/src/fmp4/{mod,init}.rs`, `src/lib.rs`)**:
   - Add `Brands<'a> { pub major: FourCC, pub minor: u32, pub compatible: &'a [FourCC] }`
     for `Mux::init`.
   - Move `width`/`height` into `TrackKind::Video { width: u16, height: u16 }`
     and change `InitTrack::{id, timescale}` to `NonZeroU32`.
   - Replace `Input::size: Option<u32>` and mutually-exclusive
     `Run::first_flags` / `Input::flags` with a clean typed representation
     (preserving both CMAF `Mux::new` and `Mux::mp4_atom` wire output byte for
     byte).

3. **Tests, compile-fail guards, examples, docs, and verification**:
   - Add unit tests proving `Demux` and `Stream` fail closed on reuse after any
     error, plus `compile_fail` doctests proving `Demux`/`Stream` cannot be used
     after `finish` and audio `InitTrack` carries no dimensions.
   - Update `kodecs-mp4/src/test.rs`, `kodecs-mp4/src/mp4/recording/test.rs`,
     `kodecs-mp4/examples/record.rs`, `kodecs-mp4/fuzz/`, `kodecs-mp4/README.md`,
     and root `llms.txt`.
   - If any `.rt` file changes, run `just rattle-prove` on Linux and commit
     updated `kodecs-mp4/mir/` records.
   - Land with a `feat(kodecs-mp4)!:` commit title (leaving `Cargo.toml`
     version to `release-plz`).
   - Run `nix develop --command just ci` (including `rattle-check`,
     `rattle-package`, `wasm32-unknown-unknown` check, unit tests, and doctests).

## Hosts

- linux - `just ci` and `just rattle-prove` (if `.rt` changes) run on Linux

## Related

- [anti-misuse APIs epic](/quest/m2/anti-misuse-apis/README.md)
