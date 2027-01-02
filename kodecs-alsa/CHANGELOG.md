# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.2](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.4.1...kodecs-alsa-v0.4.2) - 2027-01-02

### Other

- *(alsa)* prove PCM layout and transfer checks in Rattle ([#1026](https://github.com/moq-dev/kodecs/pull/1026))

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.4.0...kodecs-alsa-v0.4.1) - 2027-01-01

### Fixed

- *(kodecs-alsa)* refuse null objects and run the wrappers on a mock driver ([#968](https://github.com/moq-dev/kodecs/pull/968))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.3.0...kodecs-alsa-v0.4.0) - 2026-12-29

### Added

- *(kodecs-alsa)* [**breaking**] make PCM streams direction-, state-, and format-typed ([#805](https://github.com/moq-dev/kodecs/pull/805))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.5...kodecs-alsa-v0.3.0) - 2026-12-27

### Added

- [**breaking**] harden public enum coverage and SRT seed API ([#664](https://github.com/moq-dev/kodecs/pull/664))

### Fixed

- *(kodecs-alsa)* reject Format::Unknown before calling libasound ([#595](https://github.com/moq-dev/kodecs/pull/595))
- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))

## [0.2.5](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.4...kodecs-alsa-v0.2.5) - 2026-12-23

### Fixed

- *(kodecs-alsa)* return errors for early and miscounted poll calls ([#459](https://github.com/moq-dev/kodecs/pull/459))

## [0.2.4](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.3...kodecs-alsa-v0.2.4) - 2026-12-20

### Other

- Gate kodecs-alsa crate-level rustdoc on Linux ([#380](https://github.com/moq-dev/kodecs/pull/380))

## [0.2.3](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.2...kodecs-alsa-v0.2.3) - 2026-12-14

### Other

- *(kodecs-alsa)* document every public export ([#296](https://github.com/moq-dev/kodecs/pull/296))
- audit crate guides, downstream use and rustdoc coverage ([#289](https://github.com/moq-dev/kodecs/pull/289))
- add Nightly Miri, ASan/LSan, semver checks, and bindgen layout assertions ([#288](https://github.com/moq-dev/kodecs/pull/288))

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.1...kodecs-alsa-v0.2.2) - 2026-12-13

### Other

- Fix kodecs-alsa error overflow, poll flag truncation, and loader path ([#262](https://github.com/moq-dev/kodecs/pull/262))
- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.2.0...kodecs-alsa-v0.2.1) - 2026-12-07

### Other

- move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-alsa-v0.1.1...kodecs-alsa-v0.2.0) - 2026-12-07

### Other

- *(kodecs-alsa)* [**breaking**] ship 0.2 with a trimmed API, fallible state readers, and an opaque LoadError ([#182](https://github.com/moq-dev/kodecs/pull/182))

### Changed

- **Breaking:** `PCM::open`, `Ctl::open`, and `HintIter::new` take a `&CStr`; their `&str`
  duplicates `PCM::new`, `Ctl::new`, and `HintIter::new_str` are gone, with
  `impl From<NulError> for Error`. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `PCM::state`, `Status::get_state`, and `Info::get_stream` return `Result`, with
  `Error::Alsa(func, ENOTSUP)` for a value the crate doesn't know, instead of panicking.
- **Breaking:** `LoadError` is an opaque struct instead of `Arc<libloading::Error>`.

### Removed

- **Breaking:** `Direction::input()`, `Direction::output()`, `PCM::state_raw()`, and the
  `config` module (`update`, `update_free_global`). See [MIGRATE.md](MIGRATE.md).

## [0.1.1](https://github.com/moq-dev/kodecs/compare/162e67b9341e716b18ca24858a05274e3988b5f2...kodecs-alsa-v0.1.1) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))
