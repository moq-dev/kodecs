# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
