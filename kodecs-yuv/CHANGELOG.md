# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
