# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-rtsp-v0.1.0...kodecs-rtsp-v0.2.0) - 2026-12-29

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- Type RTSP RTP/RTCP events, poison Depacketizer on error, and enforce monotonic clocks ([#817](https://github.com/moq-dev/kodecs/pull/817))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
