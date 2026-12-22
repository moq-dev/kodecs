# [M] Add proptest state-machine verification for kodecs-mpegts

## Goal

Verify `kodecs-mpegts`'s `Schedule` (T-STD buffer bounds, byte conservation,
monotonic PCRs within +/-500 ns, CC progression, and TR 101 290 PAT/PMT/SI
cadence) and demux/`Step`/SI/program clocks (chunk-size invariance, bounded
memory, and monotonic unwrapped program clock and per-stream decode time using
DTS when present, allowing reordered B-picture video PTS in decode order, across
drops, duplicates, 33-bit wraps, PMT revisions/PID moves, and clock steps) with
fast `proptest` state-machine models, leaving MoQ-layer `jitter.rs` proptests in
`moq-dev/moq`.

## Plan

Imported 2026-12-07 from [#220](https://github.com/moq-dev/kodecs/issues/220)
(the pure-TS half of `moq-dev/moq`'s `quest/m3/ts-verify/proptest.md` from
[moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)).

Decided 2026-12-21 (maintainer, `/quest-plan` audit), superseding the plan to run
after consolidation: ✅ write the models first, against today's public surface
(rejected: waiting for the unified `ProgramClock`, `Continuity`, and `Schedule`).
Consolidation rewrites the scheduler and the clocks, so the models are its safety
net. Assert on packets in and out rather than on internal types, so they survive it
unchanged.

Scope:

- `Schedule` property model: generate randomized PIDs, bitrates, frame
  sizes/bursts, audio packing, PMT revisions, and `mux_rate` values; assert
  T-STD buffer bounds (`TB`/`MB`/`EB`/`B`/`TBsys`/`Bsys`), byte conservation,
  monotonic PCRs within +/-500 ns of byte position, valid CC progression, and
  PAT/PMT/SI cadence within TR 101 290 limits.
- Demux / `Step` / SI / program clock property model: generate valid TS streams
  subjected to arbitrary byte chunking, packet drops, packet duplicates, 33-bit
  PCR/PTS wraps, mid-stream PMT revisions/PID moves, and flagged/unflagged clock
  steps; assert chunk-size invariance, bounded memory, and per-timeline
  monotonicity of the unwrapped program clock and per-stream decode time (using
  DTS when present, allowing reordered B-picture video PTS in decode order).
- Keep default `proptest` case counts fast for local and merge-queue `just ci`
  runs, relying on `proptest`'s standard `PROPTEST_CASES` env var for deeper
  local or manual runs.

## Related

- [Consolidate kodecs-mpegts](/quest/m2/kodecs-mpegts/consolidate.md) - rewrites what these models check
- [Consolidate ported kodecs-mpegts unit tests](/quest/m2/kodecs-mpegts/prune-tests.md) - finishes `#220`
