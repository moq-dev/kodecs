# [M] Consolidate ported kodecs-mpegts unit tests

## Goal

Collapse repetitive unit-test permutations ported into `kodecs-mpegts`
(`schedule`, `health`, `psi`, `mux_rate`, `step`, `video`, `video_timing`, and
parser/muxer unit tests) into parameterized tables and property/model checks
while preserving distinct edge cases and reporting before/after test LOC,
coverage, and test runtime, leaving `moq-mux` fMP4/MKV/FLV/MoQ-TS integration
tests and `test/ts/` in `moq-dev/moq`.

## Plan

Imported 2026-12-07 from [#220](https://github.com/moq-dev/kodecs/issues/220)
(the pure-TS half of `moq-dev/moq`'s `quest/m4/prune-tests/moq-mux-ts.md` from
[moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)).

Runs after [consolidate](/quest/m2/kodecs-mpegts/consolidate.md),
[proptest](/quest/m2/kodecs-mpegts/proptest.md), and
[fuzz](/quest/m2/kodecs-mpegts/fuzz.md) so redundant unit-test permutations are
replaced against the final internal abstractions and verified property/fuzz
coverage without rewriting tests twice. Delete narrow overlapping per-bug tests
only where a parameterized table, property model, or fuzz regression covers the
same invariant, and report before/after test LOC, coverage, and runtime in the
PR.

## Required

- [Consolidate kodecs-mpegts](/quest/m2/kodecs-mpegts/consolidate.md) - settles internal module and test layout first
- [Add proptest verification](/quest/m2/kodecs-mpegts/proptest.md) - property models cover permutation matrices before trimming unit tests
- [Add cargo-fuzz targets](/quest/m2/kodecs-mpegts/fuzz.md) - fuzz targets and regression replay exist before trimming overlap

## Closes

- [#220](https://github.com/moq-dev/kodecs/issues/220)
