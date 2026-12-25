# [L] Extract streaming sans-IO fMP4/CMAF Demux and Mux

## Goal

`kodecs-mp4` provides a streaming sans-IO fMP4/CMAF `Demux` and `Mux` whose
hostile-input bounds hold by construction, eliminating `moq-mux`'s
`fmp4/metadata.rs` pre-scanner.

Non-goals: MoQ broadcast, catalog, producer, or consumer shells (which remain
in `moq-mux`); regular non-fragmented MP4 recording writer; publishing to
crates.io.

## Plan

Extract pure sans-IO fMP4/CMAF demuxing, fragment muxing, init-segment
synthesis, and timed-text (`wvtt`/`stpp`) framing from `moq-dev/moq`'s
`rs/moq-mux/src/container/fmp4/` (~8,130 non-test LOC minus MoQ
broadcast/catalog/producer/consumer adapters) into `kodecs-mp4::fmp4::{Demux, Mux}`:

- **Audit recent `moq-dev/moq` churn first**: `moq-mux/src/container/fmp4` is
  high-churn (60 commits since 2026-11-24). Review recent `moq` commits before
  extracting and coordinate with `moq-dev/moq`'s
  `quest/0.24/fmp4-fragment-bound.md`,
  `quest/0.24/hls-and-mp4-reader-rotation.md`,
  `quest/0.23/hang-media-core.md` (CMAF init helpers), and
  `kixel-ai/rattle2`'s `rattle/moq_mux_{core,fmp4}` parity checks so no recent
  fix or invariant is dropped.
- **Structural hostile-input defense**: matching the invariant proven in
  `rattle2/rattle/moq_mux_core/src/fmp4.rt`, stream `trun` entries lazily via
  `TrunView<'a>` and require every sample to address real `mdat` bytes within
  caller-configured bounds. This makes `moq-mux/src/container/fmp4/metadata.rs`
  (621 LOC) completely obsolete rather than porting a shadow pre-scanner.
- **Streaming `mdat` without full-box buffering**:
  - `Demux` emits `mdat` sample payloads incrementally as slice/chunk events
    (`Start`/`Data`/`End`) so demuxing never buffers whole `mdat` boxes.
  - `Mux` writes `moof` + `mdat` headers ahead of sample slices without copying
    payloads into an owned `Mdat`.
- **Codec parser boundary**: reuse per-codec parser crates from
  [#543](https://github.com/moq-dev/kodecs/issues/543) where available, keeping
  MoQ catalog bridging out of `kodecs-mp4`.
- **Verification**: port `fmp4` unit and property tests, add
  allocation-ceiling tests covering every attack vector from
  `moq-mux/src/container/fmp4/metadata.rs`, and add fuzz targets exercising
  streaming fragment demuxing.

## Required

- [Build zero-copy ISOBMFF box cursor, lazy table views, and >4 GiB writer](/quest/m2/kodecs-mp4/box-core.md) - provides the zero-copy box cursor, `TrunView`, and streaming `mdat` box writer

## Related

- [Extract MP4/fMP4 sample tables, edit lists, and seekable mp4::Index](/quest/m2/kodecs-mp4/index.md) - shares edit-list and sample timing helpers
- [#540](https://github.com/moq-dev/kodecs/issues/540)
- [#543](https://github.com/moq-dev/kodecs/issues/543) - per-codec parser crates reused where available
