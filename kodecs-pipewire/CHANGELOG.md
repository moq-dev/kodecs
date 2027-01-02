# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.5](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.3.4...kodecs-pipewire-v0.3.5) - 2027-01-02

### Other

- *(kodecs-pipewire)* prove SPA framing, format negotiation and buffer leases in Rattle ([#1027](https://github.com/moq-dev/kodecs/pull/1027))

## [0.3.4](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.3.3...kodecs-pipewire-v0.3.4) - 2027-01-01

### Fixed

- *(kodecs-pipewire)* refuse stream changes during destruction and bound SPA slices ([#963](https://github.com/moq-dev/kodecs/pull/963))

## [0.3.3](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.3.2...kodecs-pipewire-v0.3.3) - 2026-12-29

### Other

- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))

## [0.3.2](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.3.1...kodecs-pipewire-v0.3.2) - 2026-12-28

### Other

- upgrade klaw dev-dependency to 0.8 ([#726](https://github.com/moq-dev/kodecs/pull/726))

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.3.0...kodecs-pipewire-v0.3.1) - 2026-12-27

### Fixed

- *(pipewire)* reject reentrant connections during stream disconnect ([#705](https://github.com/moq-dev/kodecs/pull/705))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.2.0...kodecs-pipewire-v0.3.0) - 2026-12-27

### Added

- [**breaking**] harden public enum coverage and SRT seed API ([#664](https://github.com/moq-dev/kodecs/pull/664))
- *(pipewire)* [**breaking**] fix stream direction at creation and keep raw events private ([#593](https://github.com/moq-dev/kodecs/pull/593))

### Fixed

- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Fix Nightly benchmark baseline poisoning, stale pins, and fuzz/benchmark budget ([#587](https://github.com/moq-dev/kodecs/pull/587))
- Wait for PipeWire graph completion in buffer lease tests ([#629](https://github.com/moq-dev/kodecs/pull/629))
- Migrate kodecs-pipewire, kodecs-rtmp, kodecs-srt, and kodecs-vaapi to klaw 0.7 ([#624](https://github.com/moq-dev/kodecs/pull/624))
- Speed up Miri 6.5x and gate FFI crate changes on path-scoped Miri in quest.toml ([#619](https://github.com/moq-dev/kodecs/pull/619))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-pipewire-v0.1.0...kodecs-pipewire-v0.2.0) - 2026-12-23

### Added

- *(kodecs-pipewire)* [**breaking**] hide the raw bindings and return Node and Metadata send errors ([#494](https://github.com/moq-dev/kodecs/pull/494))
- *(kodecs-pipewire)* [**breaking**] lease buffers past the process callback ([#477](https://github.com/moq-dev/kodecs/pull/477))
- *(kodecs-pipewire)* [**breaking**] add clients, links, and load_from for moq-audio ([#478](https://github.com/moq-dev/kodecs/pull/478))
- *(kodecs-pipewire)* [**breaking**] keep the loop on the thread that owns it ([#455](https://github.com/moq-dev/kodecs/pull/455))
