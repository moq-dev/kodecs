# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
