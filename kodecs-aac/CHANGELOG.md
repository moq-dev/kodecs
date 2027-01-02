# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-aac-v0.3.0...kodecs-aac-v0.3.1) - 2027-01-02

### Fixed

- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(kodecs-aac)* specialize SIMD dispatch and accelerate HE-AAC and encoder kernels ([#1067](https://github.com/moq-dev/kodecs/pull/1067))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-aac-v0.2.0...kodecs-aac-v0.3.0) - 2027-01-01

### Added

- *(kodecs-aac)* decode whole packets in Rattle, add resets, and verify ADTS CRCs ([#981](https://github.com/moq-dev/kodecs/pull/981))
- *(kodecs-h265)* [**breaking**] let a PPS come before its SPS, over a shared CABAC engine ([#904](https://github.com/moq-dev/kodecs/pull/904))

### Fixed

- *(kodecs-h264)* refuse forbidden zeros in a slice's padding, and bound the RBSP reader at its stop bit ([#995](https://github.com/moq-dev/kodecs/pull/995))
- *(kodecs-aac)* keep encoder scalefactors within reach, isolate the 7.1 LFE, and map SBR rates by range ([#965](https://github.com/moq-dev/kodecs/pull/965))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Bound escaped H.264 slice header parsing at the RBSP stop bit ([#925](https://github.com/moq-dev/kodecs/pull/925))
- Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks ([#851](https://github.com/moq-dev/kodecs/pull/851))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn ([#821](https://github.com/moq-dev/kodecs/pull/821))
- Replace AAC and AEC static initializer blobs with in-place heap initialization ([#846](https://github.com/moq-dev/kodecs/pull/846))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-aac-v0.1.1...kodecs-aac-v0.2.0) - 2026-12-29

### Added

- *(kodecs-aac)* [**breaking**] align speaker order and type framing and encoder settings ([#803](https://github.com/moq-dev/kodecs/pull/803))

### Other

- Eliminate 42–210 KiB audio stack copies (Slot/in-place init) and harden Opus/protocol rollbacks (do ... finally) ([#822](https://github.com/moq-dev/kodecs/pull/822))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))

## [0.1.1](https://github.com/moq-dev/kodecs/compare/kodecs-aac-v0.1.0...kodecs-aac-v0.1.1) - 2026-12-28

### Other

- let release-plz manage the six published crates ([#776](https://github.com/moq-dev/kodecs/pull/776))
