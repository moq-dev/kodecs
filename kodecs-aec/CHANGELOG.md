# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-aec-v0.2.1...kodecs-aec-v0.2.2) - 2027-01-02

### Fixed

- harden AEC reset, MP4 indexing, RTSP authorization and SRT listener checks ([#1015](https://github.com/moq-dev/kodecs/pull/1015))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(kodecs-aec)* reduce FFT work in echo cancellation ([#1072](https://github.com/moq-dev/kodecs/pull/1072))
- move MP4 indexing, RTSP requests and the AEC pipeline into Rattle ([#1049](https://github.com/moq-dev/kodecs/pull/1049))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-aec-v0.2.0...kodecs-aec-v0.2.1) - 2027-01-01

### Added

- *(kodecs-aec)* bypass disabled stages, and zeroize RTSP and WebRTC secrets ([#982](https://github.com/moq-dev/kodecs/pull/982))

### Fixed

- *(kodecs-aec)* forget all canceller state after an overflow, and widen fuzz and wasm parity ([#973](https://github.com/moq-dev/kodecs/pull/973))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn ([#821](https://github.com/moq-dev/kodecs/pull/821))
- Replace AAC and AEC static initializer blobs with in-place heap initialization ([#846](https://github.com/moq-dev/kodecs/pull/846))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-aec-v0.1.1...kodecs-aec-v0.2.0) - 2026-12-29

### Added

- *(kodecs-aec)* [**breaking**] make processing APIs misuse resistant ([#804](https://github.com/moq-dev/kodecs/pull/804))

### Other

- Eliminate 42–210 KiB audio stack copies (Slot/in-place init) and harden Opus/protocol rollbacks (do ... finally) ([#822](https://github.com/moq-dev/kodecs/pull/822))
- *(opus)* vectorize independent lanes and verify DSP rounding bounds ([#823](https://github.com/moq-dev/kodecs/pull/823))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))

## [0.1.1](https://github.com/moq-dev/kodecs/compare/kodecs-aec-v0.1.0...kodecs-aec-v0.1.1) - 2026-12-28

### Other

- let release-plz manage the six published crates ([#776](https://github.com/moq-dev/kodecs/pull/776))

## [0.1.0](https://github.com/moq-dev/kodecs/releases/tag/kodecs-aec-v0.1.0) - 2026-12-28

First release: echo cancellation, noise suppression, gain control, limiting and resampling.
