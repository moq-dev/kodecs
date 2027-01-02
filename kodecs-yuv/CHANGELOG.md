# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-yuv-v0.2.1...kodecs-yuv-v0.2.2) - 2027-01-02

### Added

- *(kodecs-yuv)* add Mitchell and Lanczos3 resize filters ([#1061](https://github.com/moq-dev/kodecs/pull/1061))

### Fixed

- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(kodecs-yuv)* vectorize Q26 scaling, direct-store bands, horizontal-first SIMD, and fast 4:2:0 repack ([#1074](https://github.com/moq-dev/kodecs/pull/1074))
- *(swole)* bump workspace to v0.6.1 and validate Nightly bench reports ([#1024](https://github.com/moq-dev/kodecs/pull/1024))
- *(yuv)* convert and scale whole images in Rattle ([#1047](https://github.com/moq-dev/kodecs/pull/1047))
- ship license files in kodecs-videotoolbox and kodecs-yuv ([#1043](https://github.com/moq-dev/kodecs/pull/1043))
- *(kodecs-yuv)* choose the cheaper resize pass order ([#1029](https://github.com/moq-dev/kodecs/pull/1029))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-yuv-v0.2.0...kodecs-yuv-v0.2.1) - 2027-01-01

### Fixed

- *(kodecs-yuv)* bound scaler sides and keep large reductions accurate ([#976](https://github.com/moq-dev/kodecs/pull/976))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Enforce Allows.antt, OOM-swallow, Miri, RefUnwindSafe, and /specs/** guards in just/invariants.py ([#985](https://github.com/moq-dev/kodecs/pull/985))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Unify dual Rattle workspace layouts to top-level kodecs-* crates ([#894](https://github.com/moq-dev/kodecs/pull/894))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-yuv-v0.1.0...kodecs-yuv-v0.2.0) - 2026-12-29

### Added

- *(kodecs-yuv)* [**breaking**] name image fields and type-check format pairs ([#818](https://github.com/moq-dev/kodecs/pull/818))

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- *(opus)* vectorize independent lanes and verify DSP rounding bounds ([#823](https://github.com/moq-dev/kodecs/pull/823))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))
