# Harden and simplify kodecs-mpegts after 0.1.0

## Goal

Consolidate `kodecs-mpegts`'s internal clocks, continuity, multiplex TR 101 290,
Annex-B scanning, and `Schedule` table repetition into single-owner
abstractions, verify the crate with `proptest` state-machine models and
`cargo-fuzz` targets with regression replay, and consolidate ported unit tests.

## Plan

Migrated from [moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127)
and imported from [#219](https://github.com/moq-dev/kodecs/issues/219) and
[#220](https://github.com/moq-dev/kodecs/issues/220). Follows
[m1/kodecs-mpegts](/quest/m1/kodecs-mpegts/README.md) so `moq-dev/moq` adopts
`0.1.0` without waiting on internal refactoring or test expansion.
