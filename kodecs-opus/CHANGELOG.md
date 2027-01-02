# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.5.2](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.5.1...kodecs-opus-v0.5.2) - 2027-01-02

### Fixed

- *(rattle)* reject stale MIR and materialized Rust in published crates ([#1021](https://github.com/moq-dev/kodecs/pull/1021))

### Other

- *(swole)* bump workspace to v0.6.1 and validate Nightly bench reports ([#1024](https://github.com/moq-dev/kodecs/pull/1024))

## [0.5.1](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.5.0...kodecs-opus-v0.5.1) - 2027-01-01

### Fixed

- *(kodecs-opus)* allocate encoder input up front and close harness gaps ([#975](https://github.com/moq-dev/kodecs/pull/975))

### Other

- Bump snek pin to snek-v0.3.0 and retire mir2rs workarounds ([#996](https://github.com/moq-dev/kodecs/pull/996))
- Audit mir2rs unsafe runtimes under Miri and enable test-32bit across all Rattle crates ([#889](https://github.com/moq-dev/kodecs/pull/889))
- Restore RefUnwindSafe across Rattle-backed crates and add auto-trait guards ([#845](https://github.com/moq-dev/kodecs/pull/845))
- Speed up kodecs-opus CELT rotation, FFT/MDCT, and PVQ search ([#885](https://github.com/moq-dev/kodecs/pull/885))
- Optimize native-Rattle SILK encode DSP (warped autocorr, LPC, Burg) and NSQ layout ([#884](https://github.com/moq-dev/kodecs/pull/884))
- Optimize native-Rattle Opus decode, stereo deemphasis, and i16 output paths ([#883](https://github.com/moq-dev/kodecs/pull/883))
- Revert crate-wide Opus AVX2 bloat, fix test dispatch race, and tighten Allows.antt ([#848](https://github.com/moq-dev/kodecs/pull/848))
- Scope Rattle proof rules and prove codec table and cursor bounds ([#824](https://github.com/moq-dev/kodecs/pull/824))

## [0.5.0](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.4.0...kodecs-opus-v0.5.0) - 2026-12-29

### Added

- *(kodecs-opus)* [**breaking**] separate packet loss concealment and type codec settings ([#815](https://github.com/moq-dev/kodecs/pull/815))

### Other

- Eliminate 42–210 KiB audio stack copies (Slot/in-place init) and harden Opus/protocol rollbacks (do ... finally) ([#822](https://github.com/moq-dev/kodecs/pull/822))
- *(opus)* vectorize independent lanes and verify DSP rounding bounds ([#823](https://github.com/moq-dev/kodecs/pull/823))
- Stop Rattle build scripts from busting caches on PATH and Rust shell edits ([#799](https://github.com/moq-dev/kodecs/pull/799))
- audit and refresh workspace documentation ([#793](https://github.com/moq-dev/kodecs/pull/793))

## [0.4.0](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.3.3...kodecs-opus-v0.4.0) - 2026-12-28

### Other

- Port Opus CELT and the top-level codec to native Rattle ([#764](https://github.com/moq-dev/kodecs/pull/764))
- Port the Opus SILK core to native Rattle ([#752](https://github.com/moq-dev/kodecs/pull/752))

## [0.3.3](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.3.2...kodecs-opus-v0.3.3) - 2026-12-28

### Other

- Graduate Opus framing, range coding, and comb kernels ([#687](https://github.com/moq-dev/kodecs/pull/687))
- match libopus on SILK FEC failures and widen FEC reference tests ([#711](https://github.com/moq-dev/kodecs/pull/711))

## [0.3.2](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.3.1...kodecs-opus-v0.3.2) - 2026-12-27

### Other

- implement in-band FEC and add loss recovery reference tests ([#685](https://github.com/moq-dev/kodecs/pull/685))

## [0.3.1](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.3.0...kodecs-opus-v0.3.1) - 2026-12-27

### Other

- Drop tracing-attributes and remove thiserror from single-error crates ([#623](https://github.com/moq-dev/kodecs/pull/623))
- Configure docs.rs metadata, hide internal modules, and trim published crate metadata and tarballs ([#617](https://github.com/moq-dev/kodecs/pull/617))
- Overhaul READMEs, add llms.txt, fix H.264/Opus doc traps, and add runnable crate examples ([#600](https://github.com/moq-dev/kodecs/pull/600))

## [0.3.0](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.2.1...kodecs-opus-v0.3.0) - 2026-12-23

### Other

- *(deps)* move to swole 0.3.0 ([#495](https://github.com/moq-dev/kodecs/pull/495))
- *(kodecs-opus)* [**breaking**] delete the AVX2 path and forbid unsafe code ([#458](https://github.com/moq-dev/kodecs/pull/458))

## [0.2.1](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.2.0...kodecs-opus-v0.2.1) - 2026-12-20

### Added

- *(kodecs-opus)* encode and decode signed 16-bit PCM ([#410](https://github.com/moq-dev/kodecs/pull/410))

### Fixed

- *(kodecs-opus)* match libopus activity after NaN in multiframe packets ([#401](https://github.com/moq-dev/kodecs/pull/401))
- *(kodecs-opus)* fit codec setup and processing on a 512 KiB worker stack ([#383](https://github.com/moq-dev/kodecs/pull/383))

## [0.2.0](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.9...kodecs-opus-v0.2.0) - 2026-12-14

### Added

- *(kodecs-opus)* two-tier SIMD oracle, kernel microbenches, and encoder scratch fixes ([#285](https://github.com/moq-dev/kodecs/pull/285))
- *(kodecs-opus)* [**breaking**] fix edge-case panics and energy latch, drop dead features, check final_range ([#250](https://github.com/moq-dev/kodecs/pull/250))

### Other

- Close kodecs-opus's downsampled hybrid decode gap ([#335](https://github.com/moq-dev/kodecs/pull/335))
- bump swole to 0.2 for fused test lints and parallel bench checks ([#316](https://github.com/moq-dev/kodecs/pull/316))
- *(kodecs-opus)* stop zeroing per-frame decode buffers ([#271](https://github.com/moq-dev/kodecs/pull/271))
- *(kodecs-opus)* stop decode zeroing and allocating per packet ([#268](https://github.com/moq-dev/kodecs/pull/268))

## [0.1.9](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.8...kodecs-opus-v0.1.9) - 2026-12-13

### Other

- Enable clippy::allow_attributes workspace-wide ([#204](https://github.com/moq-dev/kodecs/pull/204))

## [0.1.8](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.7...kodecs-opus-v0.1.8) - 2026-12-12

### Other

- Stop multi-frame packets from latching kodecs-opus to mono ([#181](https://github.com/moq-dev/kodecs/pull/181))

## [0.1.7](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.6...kodecs-opus-v0.1.7) - 2026-12-07

### Other

- *(kodecs-opus)* close most of the bit-exact encode gap to SIMD libopus ([#192](https://github.com/moq-dev/kodecs/pull/192))

## [0.1.6](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.5...kodecs-opus-v0.1.6) - 2026-12-06

### Other

- Cut dead code and port-bringup tests from kodecs-opus and kodecs-rtmp ([#157](https://github.com/moq-dev/kodecs/pull/157))

## [0.1.5](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.4...kodecs-opus-v0.1.5) - 2026-12-05

### Other

- Check every fork's upstream, and fold the vendor syncs into one quest ([#140](https://github.com/moq-dev/kodecs/pull/140))

## [0.1.4](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.3...kodecs-opus-v0.1.4) - 2026-12-04

### Other

- bit-exact AVX2 kernels, and benchmark SIMD libopus ([#132](https://github.com/moq-dev/kodecs/pull/132))

## [0.1.3](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.2...kodecs-opus-v0.1.3) - 2026-12-04

### Other

- Switch kodecs-opus encoding to the safe libopus 1.6.1 port and delete c2rust ([#126](https://github.com/moq-dev/kodecs/pull/126))
- Port the libopus 1.6.1 CELT encoder to safe Rust ([#123](https://github.com/moq-dev/kodecs/pull/123))
- Port the libopus 1.6.1 SILK encoder to safe Rust ([#124](https://github.com/moq-dev/kodecs/pull/124))
- Switch kodecs-opus decoding to the safe libopus 1.6.1 port ([#116](https://github.com/moq-dev/kodecs/pull/116))

## [0.1.2](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.1...kodecs-opus-v0.1.2) - 2026-12-03

### Added

- *(opus)* port the libopus 1.6.1 SILK decoder to safe Rust

### Fixed

- *(opus)* refuse SILK DTX packets before updating concealment state
- *(opus)* refuse SILK DTX frames before decoding, and test partial concealment
- *(opus)* satisfy clippy, add a random-packet SILK check, and finish the quest

### Other

- Merge pull request #100 from moq-dev/quest/m1/opus-safe/decoder-silk
- Merge remote-tracking branch 'origin/main' into fix/merge-silk-decoder-port

## [0.1.1](https://github.com/moq-dev/kodecs/compare/kodecs-opus-v0.1.0...kodecs-opus-v0.1.1) - 2026-12-03

### Added

- *(opus)* port libopus 1.6.1's CELT decoder and PLC to safe Rust
- *(opus)* stage the safe libopus 1.6.1 core
- *(kodecs-opus-harness)* compare the safe Opus candidates, with a decoder fuzz target, benches, and spikes
- *(kodecs-opus-harness)* check Opus implementations against C libopus, and round float2int as libopus does

### Fixed

- *(opus)* address CELT review notes
- *(opus)* preserve libopus ICDF remainder allocation
- *(kodecs-opus)* derive SILK LTP codebook pointers from the whole table
- *(kodecs-opus)* keep buffer provenance on CELT, hybrid, and stereo SILK decode
- *(kodecs-opus)* preserve decoder buffer provenance and valid SILK state
- *(kodecs-opus-harness)* score both vector references, own scratch dirs, and cover multi-frame packets

### Other

- *(opus)* carry libopus 1.6.1's copyright holders and drop opus-pure mention
- *(opus)* document staging lint allowances
- *(opus)* cover deterministic range-coded bits
- Use shared packet bytes in Opus differential tests
- Merge main and update the Opus bridge quest link
- Merge pull request #23 from moq-dev/quest/m1/audit-code
- Merge pull request #19 from moq-dev/quest/m1/opus-safe/harness
- Merge pull request #26 from moq-dev/quest/m1/audit-deps
- Merge remote-tracking branch 'origin/main' into quest/m1/audit-code
- Merge origin/main into quest/m1/opus-safe/harness
- clarify slice padding, CUDA storage, and prerequisites
- audit the published crate documentation
- audit dependencies and refresh workflow pins
- *(kodecs-opus)* drop lint suppressions the transpiled modules no longer need

## [0.1.0]

### Added

- Forked from `unsafe-libopus` 0.2.0. Developed in moq-dev/moq as `moq-opus`, then `kopus`, and first published as `kodecs-opus`.
- A safe API: `Encoder`, `Decoder` with its `Mapping`, `Error`, and the `packet` helpers.

### Changed

- The transpiled C API (`opus_*` functions, `*_ctl!` macros, `externs`, `varargs`) is private; callers use the safe API instead.

### Fixed

- SILK and hybrid packet loss concealment, and SILK DTX comfort noise, no longer saturate to full scale.
- No pointer subtraction across allocations: the 66 `offset_from` terms c2rust made of libopus's `OPUS_COPY`/`OPUS_MOVE` type check, undefined behavior when the buffers differ, are gone.
