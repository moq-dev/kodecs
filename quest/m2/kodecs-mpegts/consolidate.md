# [L] Consolidate kodecs-mpegts Annex-B and modules

## Goal

Consolidate `kodecs-mpegts`'s Annex-B NAL scanning into one owner and its modules
into a cohesive layout so the crate is simpler to maintain and unblocks
`moq-dev/moq`'s adapter cleanup, without removing audio PES re-packing (`Pack`) or
touching `moq-dev/moq`'s MoQ shells.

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

Writing is done too. `Schedule` alone repeats the PAT, PMT and SI, from shared
`Arc<Psi>` versions, and lays both paths with one set of helpers
([#522](https://github.com/moq-dev/kodecs/pull/522)).

What remains is one PR, last so files move once (settled 2026-12-23, advisor on
[#506](https://github.com/moq-dev/kodecs/pull/506); expanded 2026-12-24, maintainer,
`/quest-plan` audit: ✅ fold `schedule.rs` submodule decomposition and hostile
multi-PID/PCR-stall model tests into this final consolidate PR, rejected: planning
a separate follow-up quest after `consolidate.md`). It deletes this file and
compares the output with `0.1.0` on the captures in `src/fuzz/captures` and
`moq-dev/moq`'s `moq-mux` test data, whole, spliced, and damaged:

- **Single Annex-B NAL scan and cohesive module layout**: build the shared
  Annex-B AU assembler on `kodecs_h264::split_annex_b` (already reused by
  `kodecs-h265`) instead of keeping a third Annex-B start-code scanner, pass
  parsed NAL slices into parameter-set handling and `video_timing`, and organize
  modules cleanly (`framer`, `clock`, `psi`, `si`, `pes`, `video`, `packetize`,
  `tstd`, `schedule`, etc.).
- **Decompose `src/schedule.rs` (3,159 LOC) and harden multi-PID model tests**:
  split `schedule.rs` (16 high/medium review findings across 5 consecutive PRs and
  an aarch64 LLVM overflow-checks miscompile in [#534](https://github.com/moq-dev/kodecs/pull/534))
  into focused submodules with narrow state boundaries (`grid`, `tables`, `tstd`,
  `admission`, `drain`), separating per-PID admission/backpressure errors from
  whole-multiplex fatal errors in types; and extend `tests/model/schedule.rs` (and
  `tests/model/receiver.rs`) with hostile multi-PID / multi-program generators
  covering far-future DTS, single-PID full decoder buffers, streamless PMT
  transitions, and fast-read VBR single-program PCR stalls.

Non-goals:

- Deleting audio PES re-packing (`Pack`), which zero-null CBR multiplexes
  require ([moq-dev/moq#5362](https://github.com/moq-dev/moq/issues/5362)).
- MoQ-side shell cleanup (`Before`/`Tally` and `Programs::clock` in
  `programs.rs`, `Import::take_over` and remaining shell split in `import.rs`,
  `si::Clock` in `si.rs`, `ts::Export` `Program<S>` handoff swaps, and
  `moq-cli` `Follower` deduplication), which stay in `moq-dev/moq`'s narrowed
  `m4/ts-simplify-import` and `m4/ts-simplify-export` quests.

## Required

- [Make kodecs-mpegts's Schedule, Unit, Slot, and write APIs value-oriented](/quest/m2/kodecs-mpegts/api-spike.md) - settles the `Schedule`/`Unit`/`Slot`/`write` API before moving modules once so tests are not rewritten twice

## Closes

- [#219](https://github.com/moq-dev/kodecs/issues/219)
