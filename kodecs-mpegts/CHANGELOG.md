# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.3.0...kodecs-mpegts-v0.3.1) - 2026-12-26

### Fixed

- *(kodecs-mpegts)* let the schedule fuzz target read slot zero ([#631](https://github.com/moq-dev/kodecs/pull/631))
- *(kodecs-mpegts)* grade clocks one PAT drops together alike ([#567](https://github.com/moq-dev/kodecs/pull/567))
- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget ([#587](https://github.com/moq-dev/kodecs/pull/587))
- Expose structured error causes in kodecs-mpegts and kodecs-rtmp ([#618](https://github.com/moq-dev/kodecs/pull/618))
- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))
- Fix macOS git, vaapi/mpegts feature leak, aarch64 sanitize, and Windows compile check ([#614](https://github.com/moq-dev/kodecs/pull/614))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))
- Swap zip for rawzip + flate2 and trim kodecs-mpegts and kodecs-opus-harness dependencies ([#604](https://github.com/moq-dev/kodecs/pull/604))
- Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples ([#600](https://github.com/moq-dev/kodecs/pull/600))
- Preserve multi-clock silence grace for a lone surviving MPEG-TS clock ([#601](https://github.com/moq-dev/kodecs/pull/601))
- Discard orphan AVC continuation slices on join or loss in kodecs-mpegts ([#594](https://github.com/moq-dev/kodecs/pull/594))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.2.0...kodecs-mpegts-v0.3.0) - 2026-12-24

### Fixed

- *(kodecs-mpegts)* [**breaking**] bound what a sender can make a schedule hold ([#533](https://github.com/moq-dev/kodecs/pull/533))
- *(kodecs-mpegts)* schedule correctly on aarch64 with overflow checks on ([#534](https://github.com/moq-dev/kodecs/pull/534))

### Other

- *(kodecs-mpegts)* [**breaking**] repeat every table from Schedule alone ([#522](https://github.com/moq-dev/kodecs/pull/522))
- *(kodecs-mpegts)* [**breaking**] keep one program clock and every timed check in Demux ([#510](https://github.com/moq-dev/kodecs/pull/510))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.1.0...kodecs-mpegts-v0.2.0) - 2026-12-23

### Other

- *(kodecs-mpegts)* [**breaking**] judge each PID's continuity once ([#506](https://github.com/moq-dev/kodecs/pull/506))
