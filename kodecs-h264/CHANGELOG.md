# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.10.0...kodecs-h264-v0.10.1) - 2027-01-02

### Added

- share H.264 and H.265 level selection and build Vulkan headers directly ([#1065](https://github.com/moq-dev/kodecs/pull/1065))
- *(h264)* expose the proven codec as a Rattle library ([#1016](https://github.com/moq-dev/kodecs/pull/1016))

### Fixed

- stage H.264 DPB stores before encoding and hide stale H.265 PPSs ([#1018](https://github.com/moq-dev/kodecs/pull/1018))
- *(kodecs-h264)* bound live IDR bursts and charge frequent keyframes ([#1017](https://github.com/moq-dev/kodecs/pull/1017))
- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(kodecs-h264)* pool encoder threads and decouple CABAC and deblocking ([#1081](https://github.com/moq-dev/kodecs/pull/1081))
- *(kodecs-vkvideo)* prove portable codec params, config, color, and session scheduling in Rattle ([#1077](https://github.com/moq-dev/kodecs/pull/1077))
- *(h264)* filter full edges and reduce residual parsing overhead ([#1059](https://github.com/moq-dev/kodecs/pull/1059))
- *(kodecs-h264)* reduce encoder setup and measure multi-reference search ([#1062](https://github.com/moq-dev/kodecs/pull/1062))
- *(h264)* cut deblocking work and use fixed 4x4 inverse scans ([#1019](https://github.com/moq-dev/kodecs/pull/1019))

## [0.10.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.9.0...kodecs-h264-v0.10.0) - 2027-01-01

### Added

- *(kodecs-h265)* [**breaking**] let a PPS come before its SPS, over a shared CABAC engine ([#904](https://github.com/moq-dev/kodecs/pull/904))
- *(h264)* port syntax and transforms to native Rattle ([#766](https://github.com/moq-dev/kodecs/pull/766))

### Fixed

- *(kodecs-h264)* refuse forbidden zeros in a slice's padding, and bound the RBSP reader at its stop bit ([#995](https://github.com/moq-dev/kodecs/pull/995))
- *(kodecs-h264)* keep long-term reference streams valid across frame_num wraps ([#993](https://github.com/moq-dev/kodecs/pull/993))
- *(kodecs-h264)* report trailing-unit OOM and stop recopying parameter sets on damaged NALs ([#990](https://github.com/moq-dev/kodecs/pull/990))
- *(kodecs-videotoolbox)* [**breaking**] contain callback UB, make PixelBuffer::import unsafe, and stop dropping decoded frames ([#966](https://github.com/moq-dev/kodecs/pull/966))
- *(kodecs-h264)* repair slides rate control ([#951](https://github.com/moq-dev/kodecs/pull/951))
- *(h264)* restore non-exhaustive public types ([#923](https://github.com/moq-dev/kodecs/pull/923))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Add High-profile 8x8 transform and zero-delay adaptive quantization to kodecs-h264 encoder ([#939](https://github.com/moq-dev/kodecs/pull/939))
- Certify kodecs-h264 core with fallible_allocations in specs/Allows.antt ([#950](https://github.com/moq-dev/kodecs/pull/950))
- Add zero-delay multi-reference P-frames and Long-Term Reference (LTR) control to kodecs-h264 encoder ([#938](https://github.com/moq-dev/kodecs/pull/938))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Bound escaped H.264 slice header parsing at the RBSP stop bit ([#925](https://github.com/moq-dev/kodecs/pull/925))
- Retire Verus completely after kodecs-h264's last Verus proofs move to Rattle ([#906](https://github.com/moq-dev/kodecs/pull/906))
- Fix MPEG-TS start-code SIMD regression, RBSP escaped finish_extension, and scanning benchmarks ([#851](https://github.com/moq-dev/kodecs/pull/851))
- Port kodecs-h264 slice decoding and decoder coordination to native Rattle ([#899](https://github.com/moq-dev/kodecs/pull/899))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Port kodecs-h264 encoder reconstruction and remaining SIMD kernels to native Rattle ([#900](https://github.com/moq-dev/kodecs/pull/900))
- Port kodecs-h264 decoder entropy, macroblock, picture, and state to native Rattle ([#837](https://github.com/moq-dev/kodecs/pull/837))
- Gate WASM parity, binary size budgets, and the browser lab ([#882](https://github.com/moq-dev/kodecs/pull/882))
- Certify H.264 and H.265 DPB fixed storage with Rattle no_more ([#880](https://github.com/moq-dev/kodecs/pull/880))
- Certify zero-alloc Rattle cores with specs/Allows.antt (no_more) and remove hot-path Vec churn ([#821](https://github.com/moq-dev/kodecs/pull/821))
- Port kodecs-h264 syntax writer, POC tracker, and CAVLC writer to native Rattle ([#838](https://github.com/moq-dev/kodecs/pull/838))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))

## [0.9.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.8.1...kodecs-h264-v0.9.0) - 2026-12-29

### Added

- *(kodecs-h264)* port the Main encoder CABAC emitter to Rattle ([#809](https://github.com/moq-dev/kodecs/pull/809))

### Other

- Port kodecs-h264 intra prediction and deblocking to native Rattle ([#806](https://github.com/moq-dev/kodecs/pull/806))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))
- Decode H.264 streams whose SPS understates level_idc ([#789](https://github.com/moq-dev/kodecs/pull/789))

## [0.8.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.8.0...kodecs-h264-v0.8.1) - 2026-12-28

### Other

- Fix kodecs-h264 Rate::Variable quality plateau on camera-1080p ([#748](https://github.com/moq-dev/kodecs/pull/748))

## [0.8.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.7.0...kodecs-h264-v0.8.0) - 2026-12-28

### Added

- [**breaking**] graduate kodecs-h265 and rbsp from rattle2 as native Rattle ([#642](https://github.com/moq-dev/kodecs/pull/642))

### Other

- Port kodecs-h264 CABAC and motion compensation to native Rattle ([#690](https://github.com/moq-dev/kodecs/pull/690))

## [0.7.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.6.2...kodecs-h264-v0.7.0) - 2026-12-28

### Added

- *(h264)* [**breaking**] decode whole access units, name planes, borrow parser units, and report keyframes ([#729](https://github.com/moq-dev/kodecs/pull/729))
- *(h264)* share one Rattle-proven DPB between kodecs-h264 and kodecs-vaapi ([#730](https://github.com/moq-dev/kodecs/pull/730))
- *(h264)* encode Main profile with CABAC ([#719](https://github.com/moq-dev/kodecs/pull/719))
- *(h264)* find scrolls and split partitions when encoding screen content ([#712](https://github.com/moq-dev/kodecs/pull/712))

### Other

- *(kodecs-h264)* encode P pictures in 7 to 16% less time with a half sample cache and shared motion vectors ([#733](https://github.com/moq-dev/kodecs/pull/733))
- Unify H.264/H.265 POC derivation and access-unit boundary framing in kodecs-h264 and kodecs-h265 ([#736](https://github.com/moq-dev/kodecs/pull/736))
- *(h264)* parse slice headers without unescaping the slice data ([#731](https://github.com/moq-dev/kodecs/pull/731))
- Report WASM decode timings and connect the codec quick starts, benchmarks and browser lab ([#734](https://github.com/moq-dev/kodecs/pull/734))
- Build static browser/WASM interactive demo suite for H.264, H.265, and Opus ([#715](https://github.com/moq-dev/kodecs/pull/715))

## [0.6.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.6.1...kodecs-h264-v0.6.2) - 2026-12-27

### Fixed

- *(kodecs-h264)* carry FrameNumOffset through wrapping frame_num gaps ([#649](https://github.com/moq-dev/kodecs/pull/649))
- address spec, V4L2, doc, and lint audit findings across workspace ([#560](https://github.com/moq-dev/kodecs/pull/560))

### Other

- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))
- Eliminate redundant work in H.264 conformance, H.264 rate-control, and VA-API tests ([#616](https://github.com/moq-dev/kodecs/pull/616))
- Invoke verus directly against Nix's prebuilt libvstd and set quest.toml dev_shell ([#606](https://github.com/moq-dev/kodecs/pull/606))
- Clear DPB references and sequence order state in kodecs-h264 Decoder::flush ([#603](https://github.com/moq-dev/kodecs/pull/603))
- Verify kodecs-h264 MC guard and align Verus/unsafe docs ([#605](https://github.com/moq-dev/kodecs/pull/605))
- Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples ([#600](https://github.com/moq-dev/kodecs/pull/600))
- Enforce Config::max_level NAL budget from byte 0 in kodecs-h264 Decoder ([#596](https://github.com/moq-dev/kodecs/pull/596))

## [0.6.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.6.0...kodecs-h264-v0.6.1) - 2026-12-24

### Other

- *(kodecs-h264)* close the decoder speed quest ([#524](https://github.com/moq-dev/kodecs/pull/524))
- *(kodecs-h264)* decode 2-4% faster on arm64 with a NEON chroma kernel ([#519](https://github.com/moq-dev/kodecs/pull/519))
- *(kodecs-h264)* decode 2-5% faster with cheaper macroblock parsing and reconstruction ([#517](https://github.com/moq-dev/kodecs/pull/517))
- *(kodecs-h264)* decode 1-5% faster with cheaper deblocking setup ([#512](https://github.com/moq-dev/kodecs/pull/512))

## [0.6.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.5.3...kodecs-h264-v0.6.0) - 2026-12-23

### Added

- *(kodecs-h264)* configure the decoder's reorder depth and maximum level ([#480](https://github.com/moq-dev/kodecs/pull/480))
- *(kodecs-h264)* encode macroblock rows on several threads ([#483](https://github.com/moq-dev/kodecs/pull/483))

### Fixed

- *(kodecs-h264)* recover from loss and join at recovery points ([#453](https://github.com/moq-dev/kodecs/pull/453))

### Other

- *(kodecs-h264)* decode 2-21% faster with one check a predicted block ([#502](https://github.com/moq-dev/kodecs/pull/502))
- *(kodecs-h264)* decode 9-23% faster with vector interpolation and residuals ([#500](https://github.com/moq-dev/kodecs/pull/500))
- *(kodecs-h264)* decode 4-17% faster with fewer branches ([#499](https://github.com/moq-dev/kodecs/pull/499))
- *(kodecs-h264)* decode CABAC residuals 25% cheaper ([#491](https://github.com/moq-dev/kodecs/pull/491))
- *(kodecs-h264)* decode 8-13% faster with vector pixel kernels ([#485](https://github.com/moq-dev/kodecs/pull/485))
- *(kodecs-h264)* encode about five times faster ([#456](https://github.com/moq-dev/kodecs/pull/456))
- *(h264)* cover isolated outer edges in macroblock deblocking ([#426](https://github.com/moq-dev/kodecs/pull/426))

## [0.5.3](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.5.2...kodecs-h264-v0.5.3) - 2026-12-22

### Other

- *(h264)* index CAVLC codes by their first eight bits ([#423](https://github.com/moq-dev/kodecs/pull/423))
- *(h264)* reuse macroblock payloads in CAVLC and CABAC ([#418](https://github.com/moq-dev/kodecs/pull/418))
- *(h264)* share motion comparisons across uniform deblocking edges ([#413](https://github.com/moq-dev/kodecs/pull/413))

## [0.5.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.5.1...kodecs-h264-v0.5.2) - 2026-12-20

### Added

- *(kodecs-h264)* signal input range and colour in the encoder SPS ([#408](https://github.com/moq-dev/kodecs/pull/408))

### Other

- refresh the weekly crate and rustdoc audit ([#404](https://github.com/moq-dev/kodecs/pull/404))
- *(kodecs-h264)* read CAVLC lookahead in a three-byte window ([#387](https://github.com/moq-dev/kodecs/pull/387))

## [0.5.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.5.0...kodecs-h264-v0.5.1) - 2026-12-17

### Added

- *(kodecs-h264)* retune encoder rate in place ([#364](https://github.com/moq-dev/kodecs/pull/364))
- *(kodecs-h264)* expose Config::level for allocation-free encoder validation ([#360](https://github.com/moq-dev/kodecs/pull/360))

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.4.2...kodecs-h264-v0.5.0) - 2026-12-14

### Added

- *(kodecs-h264)* [**breaking**] rate control to a target bitrate ([#275](https://github.com/moq-dev/kodecs/pull/275))
- *(kodecs-h265)* [**breaking**] bound parsing with byte budgets and level limits, and take kodecs-h264's syntax alone ([#255](https://github.com/moq-dev/kodecs/pull/255))
- *(kodecs-h264)* [**breaking**] encode P frames between requested key frames ([#252](https://github.com/moq-dev/kodecs/pull/252))

### Other

- *(kodecs-h264)* lint the decoder without the encoder ([#317](https://github.com/moq-dev/kodecs/pull/317))
- bump swole to 0.2 for fused test lints and parallel bench checks ([#316](https://github.com/moq-dev/kodecs/pull/316))
- *(h264)* share chroma deblocking setup and simplify edge filters ([#303](https://github.com/moq-dev/kodecs/pull/303))
- *(kodecs-h264)* simplify kernel dispatch and refresh the code audit ([#302](https://github.com/moq-dev/kodecs/pull/302))
- Upgrade the H.264 proof toolchain for derived trait checks ([#295](https://github.com/moq-dev/kodecs/pull/295))
- *(test)* run the workspace's tests concurrently with swole test ([#281](https://github.com/moq-dev/kodecs/pull/281))
- *(h264)* precompute deblocking limits and write vertical chroma pairs directly ([#287](https://github.com/moq-dev/kodecs/pull/287))
- *(h264)* vectorize strong deblocking and batch coded-block checks ([#276](https://github.com/moq-dev/kodecs/pull/276))
- *(kodecs-h264)* check every kernel set on the conformance streams, add per-kernel benchmarks ([#265](https://github.com/moq-dev/kodecs/pull/265))

## [0.4.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.4.1...kodecs-h264-v0.4.2) - 2026-12-13

### Fixed

- *(kodecs-h264)* let two major versions link into one binary ([#248](https://github.com/moq-dev/kodecs/pull/248))

### Other

- *(kodecs-h264)* 2.6 to 3.3 times faster decoding through vectorized portable kernels ([#202](https://github.com/moq-dev/kodecs/pull/202))
- Remove Kani proofs and Nightly Kani job ([#246](https://github.com/moq-dev/kodecs/pull/246))
- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.4.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.4.0...kodecs-h264-v0.4.1) - 2026-12-07

### Added

- *(kodecs-h264)* encode Constrained Baseline I frames ([#180](https://github.com/moq-dev/kodecs/pull/180))
- `Decoder` decodes progressive 8-bit 4:2:0 High profile streams, including 8x8
  transforms and intra prediction, scaling matrices, and longer CAVLC level prefixes
  ([#195](https://github.com/moq-dev/kodecs/pull/195)).

### Changed

- A CABAC coefficient level of +32768 now fails with `Error::Range`.

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.3...kodecs-h264-v0.4.0) - 2026-12-07

### Added

- *(kodecs-h264)* [**breaking**] decode with no added latency through a unit handle: frames out at their last macroblock, slices decoded as their bytes arrive ([#176](https://github.com/moq-dev/kodecs/pull/176))

### Fixed

- *(kodecs-h264)* refuse pictures output out of POC order ([#179](https://github.com/moq-dev/kodecs/pull/179))

### Other

- *(ci)* pin mbx 2.0.0 ([#190](https://github.com/moq-dev/kodecs/pull/190))

### Changed

- **Breaking:** `Decoder::decode` is gone. `Decoder::unit(tag)` returns a `Decoding` handle that
  takes a NAL unit whole (`finish_with`) or as its bytes arrive (`push`, then `finish`), and
  hands out pictures as they become ready (`next_picture`). See [MIGRATE.md](MIGRATE.md).
- A picture is output at its last macroblock, before its unit ends, and a stream that declares
  `max_num_reorder_frames` or uses picture order count type 2 is output once it has reordered
  that much, rather than when the buffer fills. A stream that reorders more than it declares
  fails with `Error::Order`.

## [0.3.3](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.2...kodecs-h264-v0.3.3) - 2026-12-05

### Other

- Fix the h264-reference encode tests and cut duplicate spec copies and fake codecs from the H.26x tests ([#158](https://github.com/moq-dev/kodecs/pull/158))

## [0.3.2](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.1...kodecs-h264-v0.3.2) - 2026-12-05

### Other

- Prove the scalar kernels equal the spec with Kani, and fuzz the SIMD kernels ([#142](https://github.com/moq-dev/kodecs/pull/142))
- Decode Main profile: CABAC, B slices, and weighted prediction ([#141](https://github.com/moq-dev/kodecs/pull/141))

### Added

- `Decoder` decodes progressive 8-bit 4:2:0 Main profile streams: CABAC, B slices with spatial
  and temporal direct prediction, and implicit and explicit weighted prediction.

### Changed

- `Decoder` fails with `Error::Range` on scaled coefficients beyond 16 bits (8.5.12.1), which
  it used to decode.

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.3.0...kodecs-h264-v0.3.1) - 2026-12-04

### Other

- Decode Constrained Baseline ([#130](https://github.com/moq-dev/kodecs/pull/130))

### Added

- `Decoder` decodes progressive 8-bit 4:2:0 Constrained Baseline streams (CAVLC, I and P
  slices, deblocking, and reference picture management with the sliding window and memory
  management commands) into `Picture`s, whose `plane` returns each cropped `PlaneRef`. It
  decodes the base layer of SVC and MVC streams.
- `Error::Reference` for a missing or excess reference picture, and `Error::Incomplete` for a
  picture whose slices are missing or out of order.

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.2.2...kodecs-h264-v0.3.0) - 2026-12-04

### Added

- *(kodecs-h264)* [**breaking**] parse 0.1's scope again and check decoder scope apart ([#118](https://github.com/moq-dev/kodecs/pull/118))

### Changed

- **Breaking:** the parsers take what 0.1's did again: field pictures and MBAFF, 4:0:0 to 4:4:4, bit depths up
  to 14, transform bypass, SP and SI slices, data partition A, levels Table A-1 lacks, and
  streams over their level's DPB and side limits. `Sps` and `SliceHeader` carry the new fields,
  and `SliceType` adds `Sp` and `Si`. See [MIGRATE.md](MIGRATE.md).
- **Breaking:** `Unit::Sps` and `Unit::Pps` carry the stored `Arc<Sps>` and `Arc<Pps>`, and
  `Unit::Slice { nal, header, sps, pps }` its NAL header and the sets its header parsed against. `Parser::sps` and
  `Parser::pps` return `&Arc`s.
- An SPS that can't read a stored PPS naming its id keeps the PPS for the next SPS that can,
  rather than dropping it.

### Added

- `Sps::check_decoder_scope` refuses what a progressive 8-bit 4:2:0 decoder can't decode, which
  the parsers no longer refuse for it. A decoder checks it on each slice's `Arc<Sps>`.

## [0.2.2]

### Added

- `split_annex_b` splits the next unit off an Annex B stream, for a codec that parses its own
  NAL unit header, such as kodecs-h265.

### Changed

- `Nalu::next` skips empty units and units whose header `Nalu::new` refuses, instead of
  returning `Err(Range)` for them, so its error means the stream holds no more.
  `Parser::next` skips empty units but still returns `Err(Range)` for a refused header, which
  may have been a replacement parameter set, and its other per-unit parse errors. See
  [MIGRATE.md](MIGRATE.md).

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-h264-v0.2.0...kodecs-h264-v0.2.1) - 2026-12-03

### Other

- document parameter set eviction in MIGRATE
- note parameter set eviction under Unreleased
- evict a parameter set whose replacement fails to parse

### Fixed

- `Parser` drops the stored SPS or PPS whose id a refused replacement names, so its
  slices fail with `Error::Missing` instead of using a stale set. A PPS survives its SPS
  being dropped and re-parses when the SPS returns.

## [0.2.0]

### Changed

- The crate root holds the progressive parsers, formerly `syntax`, and a writer and
  builders for them. Parsing covers progressive 8-bit 4:2:0 up to High profile, refuses
  input over its level's limits, and bounds raw NAL sizes; `SpsMetadata` reads catalog
  fields of any SPS. See [MIGRATE.md](MIGRATE.md).
- `Profile` and `Level` name every value, with `Unknown` for the rest, and type the SPS's
  `profile` and `level`. `Profile` adds the 4:4:4, scalable, multiview, and depth profiles.
- Licensed MIT OR Apache-2.0, as the derived code is gone.

### Removed

- The parser, builders, writer, and bit reader derived from cros-codecs, and the
  differential fuzz target that compared them with the new parsers.

## [0.1.0]

First release: H.264 NAL units, SPS (with VUI and HRD), PPS, and slice headers, parsed and
written. It starts from the cros-codecs parser and synthesizer moq-dev/moq's `moq-vaapi`
carried, and replaces `h264-reader` there.
