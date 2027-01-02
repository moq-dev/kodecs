# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.7.0...kodecs-mpegts-v0.8.0) - 2027-01-02

### Added

- *(kodecs-mpegts)* port demux, PSI, PES, video timing, health, damage, and clock into cohesive Rattle ([#1057](https://github.com/moq-dev/kodecs/pull/1057))

### Fixed

- *(kodecs-mpegts)* [**breaking**] roll back refused probes and restore Rust read paths ([#1022](https://github.com/moq-dev/kodecs/pull/1022))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(containers)* reduce MPEG-TS and MP4 copies and benchmark MP4 and RTP ([#1089](https://github.com/moq-dev/kodecs/pull/1089))
- *(swole)* bump workspace to v0.6.1 and validate Nightly bench reports ([#1024](https://github.com/moq-dev/kodecs/pull/1024))

## [0.7.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.6.0...kodecs-mpegts-v0.7.0) - 2027-01-01

### Added

- *(kodecs-mpegts)* [**breaking**] report the core's OOM instead of aborting, and lock mp4/rtsp parsers to no_more ([#986](https://github.com/moq-dev/kodecs/pull/986))
- *(kodecs-h265)* [**breaking**] let a PPS come before its SPS, over a shared CABAC engine ([#904](https://github.com/moq-dev/kodecs/pull/904))

### Fixed

- *(kodecs-h264)* refuse forbidden zeros in a slice's padding, and bound the RBSP reader at its stop bit ([#995](https://github.com/moq-dev/kodecs/pull/995))
- *(kodecs-mpegts)* [**breaking**] read component splices, refuse an invalid PMT PID, and stage AVC parameter sets ([#971](https://github.com/moq-dev/kodecs/pull/971))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- *(kodecs-mpegts)* move writers, sections, tables, steps and PES into Rattle ([#989](https://github.com/moq-dev/kodecs/pull/989))
- Enforce Allows.antt, OOM-swallow, Miri, RefUnwindSafe, and /specs/** guards in just/invariants.py ([#985](https://github.com/moq-dev/kodecs/pull/985))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Bound escaped H.264 slice header parsing at the RBSP stop bit ([#925](https://github.com/moq-dev/kodecs/pull/925))
- Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks ([#851](https://github.com/moq-dev/kodecs/pull/851))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Unify dual Rattle workspace layouts to top-level kodecs-* crates ([#894](https://github.com/moq-dev/kodecs/pull/894))
- Make kodecs-mpegts mux_rate::Meter phase-independent and stop bad PCR-only CCs from breaking open PES ([#903](https://github.com/moq-dev/kodecs/pull/903))
- Move kodecs-mpegts's scheduler queues and slot admission into its Rattle core ([#901](https://github.com/moq-dev/kodecs/pull/901))
- Move kodecs-mpegts's clock, table, health, and slot arithmetic to Rattle, with klaw models ([#888](https://github.com/moq-dev/kodecs/pull/888))

## [0.6.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.5.1...kodecs-mpegts-v0.6.0) - 2026-12-29

### Added

- *(kodecs-h265)* [**breaking**] make parser API presence-safe and staged ([#790](https://github.com/moq-dev/kodecs/pull/790))

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- *(mpegts)* stop warning captures racing other test threads ([#783](https://github.com/moq-dev/kodecs/pull/783))

## [0.5.1](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.5.0...kodecs-mpegts-v0.5.1) - 2026-12-28

### Other

- updated the following local packages: kodecs-h264

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.4.0...kodecs-mpegts-v0.5.0) - 2026-12-28

### Added

- [**breaking**] graduate kodecs-h265 and rbsp from rattle2 as native Rattle ([#642](https://github.com/moq-dev/kodecs/pull/642))

### Fixed

- *(kodecs-h265)* keep the PPS across incompatible SPS updates ([#769](https://github.com/moq-dev/kodecs/pull/769))

### Other

- Port kodecs-mpegts demux and video timing to native Rattle ([#768](https://github.com/moq-dev/kodecs/pull/768))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.3.1...kodecs-mpegts-v0.4.0) - 2026-12-28

### Added

- *(h264)* [**breaking**] decode whole access units, name planes, borrow parser units, and report keyframes ([#729](https://github.com/moq-dev/kodecs/pull/729))

### Fixed

- *(mpegts)* sync moq's MPEG-TS robustness fixes ([#723](https://github.com/moq-dev/kodecs/pull/723))

### Other

- Port kodecs-mpegts framing, clocks, and T-STD scheduling ([#693](https://github.com/moq-dev/kodecs/pull/693))
- Unify H.264/H.265 POC derivation and access-unit boundary framing in kodecs-h264 and kodecs-h265 ([#736](https://github.com/moq-dev/kodecs/pull/736))
- Fix audit P2 hygiene in kodecs-rtmp, kodecs-v4l, kodecs-mpegts, and benchmark/CI scripts ([#722](https://github.com/moq-dev/kodecs/pull/722))

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-mpegts-v0.3.0...kodecs-mpegts-v0.3.1) - 2026-12-27

### Fixed

- *(kodecs-mpegts)* let the schedule fuzz target read slot zero ([#631](https://github.com/moq-dev/kodecs/pull/631))
- *(kodecs-mpegts)* grade clocks one PAT drops together alike ([#567](https://github.com/moq-dev/kodecs/pull/567))
- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Ship license files in kodecs-mpegts and exclude proptest-regressions in kodecs-srt ([#671](https://github.com/moq-dev/kodecs/pull/671))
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
