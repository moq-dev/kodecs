# [L] Consolidate kodecs-mpegts Schedule and Annex-B

## Goal

Consolidate `kodecs-mpegts`'s Annex-B NAL scanning and `Schedule`
table-repetition ownership into single-owner abstractions so the crate is
simpler to maintain and unblocks `moq-dev/moq`'s adapter cleanup, without
removing audio PES re-packing (`Pack`) or touching `moq-dev/moq`'s MoQ shells.

## Plan

Imported 2026-12-07 from [#219](https://github.com/moq-dev/kodecs/issues/219)
(migrated from `moq-dev/moq`'s `ts-simplify-import` and the pure-TS half of
`ts-simplify-export` in [moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)).

Settled (2026-12-07, `/quest-import` of
[#219](https://github.com/moq-dev/kodecs/issues/219)):

- ✅ Run this consolidation after `kodecs-mpegts 0.1.0` publishes so
  `moq-dev/moq` unblocks immediately; public types that change ship in the next
  breaking release for `moq-dev/moq`'s `m4/ts-simplify-import` to adopt
  (rejected: holding `0.1.0` until consolidation lands).

Reading is done. `Demux` keeps the only continuity chain per PID
([#506](https://github.com/moq-dev/kodecs/pull/506)), the only
`clock::ProgramClock` per clock PID, the only reader of each PMT, and every
TR 101 290 count, PTS cadence included
([#510](https://github.com/moq-dev/kodecs/pull/510)).

What remains, one PR each in this order (settled 2026-12-23, advisor on
[#506](https://github.com/moq-dev/kodecs/pull/506)). Each PR rewrites this file
to what is left and compares the output with `0.1.0` on the captures in
`src/fuzz/captures` and `moq-dev/moq`'s `moq-mux` test data, whole, spliced, and
damaged:

1. **Single-owner table scheduling and unpadded/padded unification**: give
   `Schedule` sole ownership of periodic PAT/PMT/SI repetition on wire time with
   immutable `Arc<Laid>` table snapshots (removing dual `Psi` state mirroring),
   and unify duplicated occupancy, table holding/dedup, `enforce()`, and
   `retire()` helpers shared between unpadded (`next()`/`admit()`) and padded
   (`padded()`) paths in `schedule.rs`. With no SI copy following the media, an
   old version can no longer follow its replacement
   ([#492](https://github.com/moq-dev/kodecs/issues/492)): widen
   `tests/model/schedule.rs`, which checks that on the video PID alone for now.
2. **Single Annex-B NAL scan and cohesive module layout**, last so files move
   once: build the shared Annex-B AU assembler on `kodecs_h264::split_annex_b`
   (already reused by `kodecs-h265`) instead of keeping a third Annex-B
   start-code scanner, pass parsed NAL slices into parameter-set handling and
   `video_timing`, and organize modules cleanly (`framer`, `clock`, `psi`, `si`,
   `pes`, `video`, `packetize`, `tstd`, `schedule`, etc.).

Non-goals:

- Deleting audio PES re-packing (`Pack`), which zero-null CBR multiplexes
  require ([moq-dev/moq#5362](https://github.com/moq-dev/moq/issues/5362)).
- MoQ-side shell cleanup (`Before`/`Tally` and `Programs::clock` in
  `programs.rs`, `Import::take_over` and remaining shell split in `import.rs`,
  `si::Clock` in `si.rs`, `ts::Export` `Program<S>` handoff swaps, and
  `moq-cli` `Follower` deduplication), which stay in `moq-dev/moq`'s narrowed
  `m4/ts-simplify-import` and `m4/ts-simplify-export` quests.

## Closes

- [#219](https://github.com/moq-dev/kodecs/issues/219)
- [#492](https://github.com/moq-dev/kodecs/issues/492)
