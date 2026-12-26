# Port pure-Rust codecs and protocols to native Rattle

## Goal

Port all remaining pure-Rust codec and sans-IO protocol crates in `kodecs`
(`kodecs-h264`, `kodecs-rtmp`, `kodecs-mpegts`, `kodecs-srt`, and `kodecs-opus`)
to proven native Rattle on top of
[kodecs-h265 graduation](/quest/m2/kodecs-h265-rattle.md)'s `snek` toolchain,
so every pure-Rust crate in the workspace runs on proven Rattle MIR while
published crates.io tarballs continue building offline with plain `cargo` and
no `snek`.

Non-goals: rewriting the five Linux `dlopen`/ioctl FFI driver crates
(`kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`, `kodecs-nvenc`),
which stay thin Rust FFI wrappers (extracting pure parser/DPB state cores to
Rattle only where clearly worthwhile); porting new containers
([kodecs-mp4](/quest/m2/kodecs-mp4/README.md),
[kodecs-flv](/quest/m2/kodecs-flv.md)) or `kodecs-aac`
([#556](https://github.com/moq-dev/kodecs/issues/556) /
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)), which
are written in native Rattle from the start.

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Mandate native Rattle for new pure-Rust crates in `AGENTS.md` and convert
  `kodecs-mp4` ([#540](https://github.com/moq-dev/kodecs/issues/540)) and
  `kodecs-flv` ([#542](https://github.com/moq-dev/kodecs/issues/542)) to native
  Rattle gated on `kodecs-h265-rattle.md`'s `snek` toolchain (rejected: leaving
  `kodecs-mp4` or both containers in handwritten Rust).
- ✅ Scope "port all crates to Rattle" to all six pure-Rust codec/protocol
  crates (`kodecs-h265`, `kodecs-h264`, `kodecs-rtmp`, `kodecs-mpegts`,
  `kodecs-srt`, `kodecs-opus`), keeping the five Linux `dlopen`/ioctl driver
  crates as thin Rust FFI wrappers (rejected: excluding `kodecs-opus`; forcing
  Rattle cores inside every Linux FFI driver crate up front).
- ✅ Block pure-Rust big-feature and rewrite quests behind their crate's Rattle
  port (`kodecs-h264-encoder-speed`, `h264-streaming-slice-header`,
  `kodecs-h264-api-spike`, `kodecs-rtmp-throughput`, `kodecs-srt-zero-copy-ring`,
  `wasm-browser-demo` — moving `m1` ones into `m2`), while keeping all `m0`/`m1`
  bug/soundness/CI/test-speed/dep-trim/docs quests,
  [the SRT sender redesign](https://github.com/moq-dev/kodecs/pull/592)
  (live [#435](https://github.com/moq-dev/kodecs/issues/435)/[#448](https://github.com/moq-dev/kodecs/issues/448)
  bugs, NAK DoS cap, and [moq-dev/moq#13033](https://github.com/moq-dev/moq/issues/13033)
  GSO unblock), and Linux FFI quests
  ([hw-async-pipeline](/quest/m2/hw-async-pipeline/README.md) and the PipeWire API spike)
  unblocked (rejected: blocking `kodecs-srt-sender-redesign`; global freeze on
  Linux FFI work; leaving existing-crate big features unblocked).
- ✅ Track all remaining pure-Rust crate ports as real quests in this epic
  (gated on `kodecs-h265-rattle.md` for `snek`; `kodecs-opus`'s wait on
  [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)'s
  float-DSP spike cleared in `kixel-ai/rattle2` `bbcd7c6a1`) so blocked feature
  quests link via real `## Required` dependencies (rejected: gating blocked
  features only with informal `Waiting` notes).

Shared rules for every child quest in this epic:

- **Proof & safety boundary**: write `.rt` modules with `#![total]`,
  `#![never_panics]`, and zero `unsafe`. Keep handwritten Rust shell modules
  (`cfg`, threading, `bytes::Bytes`, `std::time::Instant`, HaiCrypt crypto
  primitives, and public Rust API ergonomics) under module-level
  `#[forbid(unsafe_code)]`, isolating the generated `mir2rs` runtime (which
  contains `unsafe` — replace existing crate-root `#![forbid(unsafe_code)]`
  with per-module `#[forbid(unsafe_code)]` on shell modules unless the runtime
  lives in a separate crate, and update each crate's no-`unsafe` claims such as
  `kodecs-opus/README.md`). Document clearly in each crate's `README.md` what
  Rattle proves (64-bit `core`/`alloc` MIR) versus what is tested only
  (`mir2rs`, `rustc`, thin Rust wrappers, conformance/interop/fuzz suites).
- **Offline crates.io packaging**: every crate's `cargo package` `.crate`
  archive must materialize plain `.rs` sources and build/test offline with plain
  `cargo` and no `snek` on `PATH`.
- **Clean-room, licensing, and parity**: preserve every upstream copyright and
  license notice (`rml_rtmp`/`rml_amf0` MIT, `srt-rs` Apache-2.0, `libopus`
  BSD-3-Clause), keep `kodecs-h264` strictly clean-room per `AGENTS.md`, and
  verify full conformance, `klaw` models, interop, fuzz replay, and benchmarks
  before landing.
- **Shadow-port retirement**: once a crate graduates a shadow port from
  `kixel-ai/rattle2` (`kodecs_h264`, `h264_transform`, `kodecs_rtmp_wire`,
  `opus_range`, `comb`), migrate unique `parity/` vectors into permanent tests
  here and file a follow-up retirement issue in `kixel-ai/rattle2`.
- **Hosts**: proving `.rt` edits requires x86-64 Linux (`azure-x64`).

## Related

- [Graduate kodecs-h265 and rbsp from rattle2 as native Rattle](/quest/m2/kodecs-h265-rattle.md) - Vertical Slice #1 establishing the shared `snek`, R2 MIR, and crates.io `.rs` materialization pipeline
- [Port kodecs-h264 CABAC and motion compensation to native Rattle](/quest/m2/kodecs-h264-cabac-mc-rattle.md) - first `kodecs-h264` Rattle graduation ([#568](https://github.com/moq-dev/kodecs/issues/568)) ahead of the rest of `kodecs-h264`
- [kodecs-mp4](/quest/m2/kodecs-mp4/README.md) - new container crate written in native Rattle
- [Extract sans-IO kodecs-flv](/quest/m2/kodecs-flv.md) - new container crate written in native Rattle
- [#556](https://github.com/moq-dev/kodecs/issues/556) - `kodecs-aac` Rattle-first codec (float-DSP spike [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) completed in `bbcd7c6a1`)
