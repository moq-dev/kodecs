# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-rtsp-v0.3.0...kodecs-rtsp-v0.3.1) - 2027-01-02

### Fixed

- harden AEC reset, MP4 indexing, RTSP authorization and SRT listener checks ([#1015](https://github.com/moq-dev/kodecs/pull/1015))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(containers)* reduce MPEG-TS and MP4 copies and benchmark MP4 and RTP ([#1089](https://github.com/moq-dev/kodecs/pull/1089))
- move MP4 indexing, RTSP requests and the AEC pipeline into Rattle ([#1049](https://github.com/moq-dev/kodecs/pull/1049))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-rtsp-v0.2.0...kodecs-rtsp-v0.3.0) - 2027-01-01

### Added

- *(kodecs-mpegts)* [**breaking**] report the core's OOM instead of aborting, and lock mp4/rtsp parsers to no_more ([#986](https://github.com/moq-dev/kodecs/pull/986))
- *(kodecs-aec)* bypass disabled stages, and zeroize RTSP and WebRTC secrets ([#982](https://github.com/moq-dev/kodecs/pull/982))
- [**breaking**] make pre-release error enums non-exhaustive and check kodecs-webrtc session semver ([#905](https://github.com/moq-dev/kodecs/pull/905))

### Fixed

- *(kodecs-h264)* refuse forbidden zeros in a slice's padding, and bound the RBSP reader at its stop bit ([#995](https://github.com/moq-dev/kodecs/pull/995))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Enforce Allows.antt, OOM-swallow, Miri, RefUnwindSafe, and /specs/** guards in just/invariants.py ([#985](https://github.com/moq-dev/kodecs/pull/985))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Bound escaped H.264 slice header parsing at the RBSP stop bit ([#925](https://github.com/moq-dev/kodecs/pull/925))
- Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks ([#851](https://github.com/moq-dev/kodecs/pull/851))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Model-check kodecs-rtsp, kodecs-mp4, and kodecs-nvenc with klaw ([#876](https://github.com/moq-dev/kodecs/pull/876))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))
- Prove OOM-free container and protocol cores with specs/Allows.antt (fallible_allocations) ([#820](https://github.com/moq-dev/kodecs/pull/820))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-rtsp-v0.1.0...kodecs-rtsp-v0.2.0) - 2026-12-29

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- Type RTSP RTP/RTCP events, poison Depacketizer on error, and enforce monotonic clocks ([#817](https://github.com/moq-dev/kodecs/pull/817))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
