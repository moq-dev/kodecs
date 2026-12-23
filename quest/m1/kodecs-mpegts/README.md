# Extract and publish kodecs-mpegts 0.1.0

## Goal

Extract `moq-mux`'s MoQ-independent MPEG-TS engine into a standalone sans-io
`kodecs-mpegts` crate, publish `0.1.0` on crates.io, and enable crates.io
trusted publishing so `moq-dev/moq` and external callers can depend on it
without `mpeg2ts`, leaving MoQ adapters, catalog schema, and audio ES framers in
`moq-dev/moq`.

## Plan

Migrated from [moq-dev/moq#11127](https://github.com/moq-dev/moq/pull/11127) and
imported from [#218](https://github.com/moq-dev/kodecs/issues/218). Split into
extraction (landing with `release = false` in `.release-plz.toml`) and the
manual `0.1.0` publish plus crates.io trusted-publisher setup, matching
`kodecs-pipewire`.

The extraction has landed, as have the fixes MoQ made since and the public API's
trim. Before `0.1.0`, fuzz the crate. Property tests, consolidation, and unit-test
pruning follow in [m2/kodecs-mpegts](/quest/m2/kodecs-mpegts/README.md).
