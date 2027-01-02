# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-flv-v0.2.1...kodecs-flv-v0.2.2) - 2027-01-02

### Fixed

- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(swole)* bump workspace to v0.6.1 and validate Nightly bench reports ([#1024](https://github.com/moq-dev/kodecs/pull/1024))
- prove replay of validated AMF0 and FLV cursors ([#1038](https://github.com/moq-dev/kodecs/pull/1038))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-flv-v0.2.0...kodecs-flv-v0.2.1) - 2027-01-01

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- *(kodecs-flv)* route messages in the proven core and prove track round trips ([#983](https://github.com/moq-dev/kodecs/pull/983))
- Enforce Allows.antt, OOM-swallow, Miri, RefUnwindSafe, and /specs/** guards in just/invariants.py ([#985](https://github.com/moq-dev/kodecs/pull/985))
- Add Android/Apple CI cross-checks, MediaFoundation rattle-package, and lint hardening ([#978](https://github.com/moq-dev/kodecs/pull/978))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn ([#821](https://github.com/moq-dev/kodecs/pull/821))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-flv-v0.1.0...kodecs-flv-v0.2.0) - 2026-12-29

### Added

- *(kodecs-flv)* [**breaking**] type audio and video packets and track layouts ([#810](https://github.com/moq-dev/kodecs/pull/810))

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))
