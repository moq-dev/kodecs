# [L] Consolidate kodecs-mpegts clocks, continuity, TR 101 290, and Schedule

## Goal

Consolidate `kodecs-mpegts`'s internal clocks, continuity checks,
multiplex-level TR 101 290 accounting, Annex-B NAL scanning, and `Schedule`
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
  `moq-dev/moq` unblocks immediately; if public types change, `release-plz`
  ships `0.2.0` for `moq-dev/moq`'s `m4/ts-simplify-import` to adopt (rejected:
  holding `0.1.0` until consolidation lands).

Scope:

1. **Single `ProgramClock`**: consolidate `kodecs-mpegts`'s overlapping
   PCR/clock trackers (`Demux::pcrs`, `Health`'s duplicate `mux_rate::Meter`,
   `Steps::clock`, and the standalone `Placement`/`Liveness`/mux-rate/SI clock
   state) behind one monotonic 27 MHz `ProgramClock` shared by placement,
   liveness, health, mux-rate, and SI.
2. **Single `Continuity` layer in `Demux`**: remove the 3 redundant per-packet
   `Continuity` copies (`Multiplex::continuity`, `SectionReassembler::continuity`,
   `step::Headers`), passing `Continuation` verdicts from `Demux`.
3. **Multiplex-level TR 101 290 in `Demux`**: move PAT interval, per-PMT-PID
   `PMT_error_2`, and per-PCR-PID checks out of per-program `Health` into
   `Demux`, eliminating counter-ownership handoff and `N+1` CRC warnings on
   shared PMT PIDs.
4. **Single Annex-B NAL scan and cohesive module layout**: build the shared
   Annex-B AU assembler on `kodecs_h264::split_annex_b` (already reused by
   `kodecs-h265`) instead of keeping a third Annex-B start-code scanner, pass
   parsed NAL slices into parameter-set handling and `video_timing`, and
   organize modules cleanly (`framer`, `clock`, `psi`, `si`, `pes`, `video`,
   `packetize`, `tstd`, `schedule`, etc.).
5. **Single-owner table scheduling and unpadded/padded unification**: give
   `Schedule` sole ownership of periodic PAT/PMT/SI repetition on wire time with
   immutable `Arc<Laid>` table snapshots (removing dual `Psi` state mirroring),
   and unify duplicated occupancy, table holding/dedup, `enforce()`, and
   `retire()` helpers shared between unpadded (`next()`/`admit()`) and padded
   (`padded()`) paths in `schedule.rs`.

Non-goals:

- Deleting audio PES re-packing (`Pack`), which zero-null CBR multiplexes
  require ([moq-dev/moq#5362](https://github.com/moq-dev/moq/issues/5362)).
- MoQ-side shell cleanup (`Before`/`Tally` and `Programs::clock` in
  `programs.rs`, `Import::take_over` and remaining shell split in `import.rs`,
  `si::Clock` in `si.rs`, `ts::Export` `Program<S>` handoff swaps, and
  `moq-cli` `Follower` deduplication), which stay in `moq-dev/moq`'s narrowed
  `m4/ts-simplify-import` and `m4/ts-simplify-export` quests.

## Required

- [Extract and publish kodecs-mpegts 0.1.0](/quest/m1/kodecs-mpegts/README.md) - runs after extraction and `0.1.0` publish
- [Add proptest verification](/quest/m2/kodecs-mpegts/proptest.md) - the models catch what the rewrite of the scheduler and clocks breaks

## Closes

- [#219](https://github.com/moq-dev/kodecs/issues/219)
