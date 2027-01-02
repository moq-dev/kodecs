# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.7.0...kodecs-h265-v0.8.0) - 2027-01-02

### Added

- *(kodecs-h265)* graduate software decode feature to public API ([#1075](https://github.com/moq-dev/kodecs/pull/1075))
- share H.264 and H.265 level selection and build Vulkan headers directly ([#1065](https://github.com/moq-dev/kodecs/pull/1065))

### Fixed

- stage H.264 DPB stores before encoding and hide stale H.265 PPSs ([#1018](https://github.com/moq-dev/kodecs/pull/1018))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(h265)* optimize decode SIMD kernels for transform, deblocking, and MC ([#1083](https://github.com/moq-dev/kodecs/pull/1083))
- *(kodecs-vkvideo)* prove portable codec params, config, color, and session scheduling in Rattle ([#1077](https://github.com/moq-dev/kodecs/pull/1077))
- *(kodecs-h265)* pool decoder buffers and bound native code size ([#1053](https://github.com/moq-dev/kodecs/pull/1053))
- *(kodecs-h265)* [**breaking**] export parameter-set methods from Rattle and bound HRD sub-layers ([#1055](https://github.com/moq-dev/kodecs/pull/1055))

## [0.7.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.6.0...kodecs-h265-v0.7.0) - 2027-01-01

### Added

- [**breaking**] remove legacy compatibility modes ([#926](https://github.com/moq-dev/kodecs/pull/926))
- *(kodecs-h265)* decode intra pictures with proven Rattle transforms and prediction ([#911](https://github.com/moq-dev/kodecs/pull/911))
- *(kodecs-h265)* [**breaking**] let a PPS come before its SPS, over a shared CABAC engine ([#904](https://github.com/moq-dev/kodecs/pull/904))
- [**breaking**] make pre-release error enums non-exhaustive and check kodecs-webrtc session semver ([#905](https://github.com/moq-dev/kodecs/pull/905))
- *(kodecs-h265)* opt-in software decoder for progressive 8-bit 4:2:0 Main-profile streams, bit-exact on every such ITU-T H.265.1 version 1 stream.

### Fixed

- *(kodecs-h264)* refuse forbidden zeros in a slice's padding, and bound the RBSP reader at its stop bit ([#995](https://github.com/moq-dev/kodecs/pull/995))
- *(kodecs-h265)* validate slice segments, handle lost IRAPs, and make parse_sps all or nothing ([#961](https://github.com/moq-dev/kodecs/pull/961))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Add a bit-exact H.265 Main-profile software decoder to kodecs-h265 ([#931](https://github.com/moq-dev/kodecs/pull/931))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Bound escaped H.264 slice header parsing at the RBSP stop bit ([#925](https://github.com/moq-dev/kodecs/pull/925))
- Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks ([#851](https://github.com/moq-dev/kodecs/pull/851))
- Fix kodecs-h265 writer validation and kodecs-mp4 poisoned-reader error (non-breaking) ([#847](https://github.com/moq-dev/kodecs/pull/847))
- Implement proven Rattle HEVC inter motion compensation, AMVP/merge, and DPB integration ([#910](https://github.com/moq-dev/kodecs/pull/910))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Unify dual Rattle workspace layouts to top-level kodecs-* crates ([#894](https://github.com/moq-dev/kodecs/pull/894))

## [0.6.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.5.0...kodecs-h265-v0.6.0) - 2026-12-29

### Added

- *(kodecs-h265)* [**breaking**] make parser API presence-safe and staged ([#790](https://github.com/moq-dev/kodecs/pull/790))

### Other

- Accelerate verified byte/bit/CRC scanning and make H.265 slice-header parsing zero-alloc ([#827](https://github.com/moq-dev/kodecs/pull/827))
- Proven Rattle H.265 header writer in kodecs-h265 and VA-API migration ([#796](https://github.com/moq-dev/kodecs/pull/796))
- Proven Rattle H.265 DPB in kodecs-h265 and VA-API migration ([#795](https://github.com/moq-dev/kodecs/pull/795))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- restore H.265 regression streams and RBSP SIMD coverage ([#785](https://github.com/moq-dev/kodecs/pull/785))

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.5...kodecs-h265-v0.5.0) - 2026-12-28

### Added

- [**breaking**] graduate kodecs-h265 and rbsp from rattle2 as native Rattle ([#642](https://github.com/moq-dev/kodecs/pull/642))

### Fixed

- *(kodecs-h265)* keep the PPS across incompatible SPS updates ([#769](https://github.com/moq-dev/kodecs/pull/769))
- *(h265)* enforce PCM coding block size bounds in Sps::parse ([#767](https://github.com/moq-dev/kodecs/pull/767))

## [0.4.5](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.4...kodecs-h265-v0.4.5) - 2026-12-28

### Other

- Unify H.264/H.265 POC derivation and access-unit boundary framing in kodecs-h264 and kodecs-h265 ([#736](https://github.com/moq-dev/kodecs/pull/736))

## [0.4.4](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.3...kodecs-h265-v0.4.4) - 2026-12-27

### Fixed

- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))

## [0.4.3](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.2...kodecs-h265-v0.4.3) - 2026-12-24

### Other

- updated the following local packages: kodecs-h264

## [0.4.2](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.1...kodecs-h265-v0.4.2) - 2026-12-23

### Other

- updated the following local packages: kodecs-h264

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.4.0...kodecs-h265-v0.4.1) - 2026-12-22

### Other

- updated the following local packages: kodecs-h264

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.3.1...kodecs-h265-v0.4.0) - 2026-12-20

### Added

- *(kodecs-h265)* [**breaking**] expose raw profile constraint bytes ([#382](https://github.com/moq-dev/kodecs/pull/382))

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.3.0...kodecs-h265-v0.3.1) - 2026-12-17

### Other

- updated the following local packages: kodecs-h264

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.8...kodecs-h265-v0.3.0) - 2026-12-14

### Added

- *(kodecs-h265)* [**breaking**] bound parsing with byte budgets and level limits, and take kodecs-h264's syntax alone ([#255](https://github.com/moq-dev/kodecs/pull/255))

### Other

- *(test)* run the workspace's tests concurrently with swole test ([#281](https://github.com/moq-dev/kodecs/pull/281))

## [0.2.8](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.7...kodecs-h265-v0.2.8) - 2026-12-13

### Other

- updated the following local packages: kodecs-h264

## [0.2.7](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.6...kodecs-h265-v0.2.7) - 2026-12-07

### Other

- move state machines to typestate and deduplicate shared patterns ([#199](https://github.com/moq-dev/kodecs/pull/199))

## [0.2.6](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.5...kodecs-h265-v0.2.6) - 2026-12-07

### Other

- updated the following local packages: kodecs-h264

## [0.2.5](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.4...kodecs-h265-v0.2.5) - 2026-12-05

### Other

- Fix the h264-reference encode tests and cut duplicate spec copies and fake codecs from the H.26x tests ([#158](https://github.com/moq-dev/kodecs/pull/158))

## [0.2.4](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.3...kodecs-h265-v0.2.4) - 2026-12-05

### Other

- updated the following local packages: kodecs-h264

## [0.2.3](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.2...kodecs-h265-v0.2.3) - 2026-12-04

### Other

- updated the following local packages: kodecs-h264

## [0.2.2](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.1...kodecs-h265-v0.2.2) - 2026-12-04

### Other

- updated the following local packages: kodecs-h264

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.2.0...kodecs-h265-v0.2.1) - 2026-12-03

### Other

- Share one Annex B splitter between kodecs-h264 and kodecs-h265 ([#104](https://github.com/moq-dev/kodecs/pull/104))

### Changed

- `Nalu::next` frames with kodecs-h264's `split_annex_b` and leaves the cursor after the unit
  it returns rather than at its header, and at the end of the stream after `NoStartCode`.
  `Nalu::new` drops anything after the header of an end of sequence or bitstream, as
  `Nalu::next` already did.

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-h265-v0.1.0...kodecs-h265-v0.2.0) - 2026-12-03

### Added

- *(kodecs-h264)* [**breaking**] write the clean syntax, delete the cros-codecs code, relicense

### Fixed

- address review of the kodecs-h264 relicense

### Other

- Merge main into h265 peek_id, reading ids through rbsp_prefix
- Describe every failure of the h265 peek_id readers
- Make kodecs-h265 parameter set peek_id public for callers

### Added

- `Sps::peek_id` is public and `Pps::peek_id` is new: the parameter set id that `Parser::parse_sps` and
  `Parser::parse_pps` drop when they refuse a base-layer unit, for a caller that caches parsed sets itself.

### Changed

- Reads through kodecs-h264 0.2, which refuses a parameter set holding a byte sequence
  7.4.1 forbids (`0x000000` to `0x000002`, or `0x000003` followed by a byte over 3) as
  `Error::Invalid("emulation_prevention_three_byte")`. A slice header still parses when
  such a sequence follows it in the slice data.

## [0.1.0]

First release: H.265 NAL units, VPS, SPS (with VUI and HRD), PPS, and slice segment headers,
parsed. It starts from the cros-codecs parser moq-dev/moq's `moq-vaapi` carried, and replaces
that one and `moq-mux`'s own SPS parser there.
