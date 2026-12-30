# Port pure-Rust codecs and protocols to native Rattle

## Goal

Port all remaining pure-Rust codec and sans-IO protocol crates in `kodecs`
(`kodecs-h264`, `kodecs-rtmp`, `kodecs-mpegts`, `kodecs-srt`, and `kodecs-opus`)
to proven native Rattle on top of
shared Rattle workspace plumbing and snek pin bump,
so every pure-Rust crate in the workspace runs on proven Rattle MIR while
published crates.io tarballs continue building offline with plain `cargo` and
no `snek`.

Non-goals: rewriting the five Linux `dlopen`/ioctl FFI driver crates
(`kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, `kodecs-vaapi`, `kodecs-nvenc`),
which stay thin Rust FFI wrappers (extracting pure parser/DPB state cores to
Rattle only where clearly worthwhile); porting new containers
(`kodecs-mp4`, `kodecs-flv`) or `kodecs-aac`
([#556](https://github.com/moq-dev/kodecs/issues/556) /
[kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)), which
are written in native Rattle from the start.

## Plan

Settled (2026-12-25, maintainer, `/quest-plan` — Rattle-first policy):

- ✅ Mandate native Rattle for new pure-Rust crates in `AGENTS.md` and convert
  `kodecs-mp4` ([#540](https://github.com/moq-dev/kodecs/issues/540)) and
  `kodecs-flv` ([#542](https://github.com/moq-dev/kodecs/issues/542)) to native
  Rattle gated on shared workspace plumbing and the snek pin bump (rejected: leaving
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
  (hw-async-pipeline and the PipeWire API spike)
  unblocked (rejected: blocking `kodecs-srt-sender-redesign`; global freeze on
  Linux FFI work; leaving existing-crate big features unblocked).
- ✅ Track all remaining pure-Rust crate ports as real quests in this epic
  (gated on shared workspace plumbing and the snek pin bump; `kodecs-opus`'s wait on
  [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352)'s
  float-DSP spike cleared in `kixel-ai/rattle2` `bbcd7c6a1`) so blocked feature
  quests link via real `## Required` dependencies (rejected: gating blocked
  features only with informal `Waiting` notes).

Decided 2026-12-26 (maintainer, `/quest-plan`):

- ✅ Remove every `- x86_64` bullet from Rattle quests and epic READMEs now.
  Keep `- linux`, and document that `azure-arm` joins `x86_64` as a peer
  proving host when the ARM64 snek pin from `kixel-ai/rattle2#510` lands.
- ✅ Split all five former `[L]` `rattle-port/*` monoliths into epic
  `README.md` summaries plus independently landable `[M]` children under
  `kodecs-h264/`, `kodecs-opus/`, `kodecs-rtmp/`, `kodecs-mpegts/`, and
  `kodecs-srt/`, preserving each settled scope, non-goal, license, proof,
  verification, and shadow-retirement detail.
- ✅ Update every cross-reference in `quest/` to the new epic or child path,
  including feature quests that now depend on `syntax-and-transforms.md`,
  `encoder.md`, `celt-and-api.md`, `sessions.md`,
  `arq-tsbpd-and-engine.md`, or the `kodecs-mpegts` epic README.

Decided 2026-12-27 (maintainer, `/quest-plan` first-principles strategic audit):

- ✅ Keep native Rattle as the long-term target for all six pure-Rust crates and
  write all new pure-Rust crates (including all five greenfield epics and the
  `kodecs-yuv` SIMD spike) in native Rattle going forward, **but stop blocking
  existing-crate Rust feature, performance, API, and demo quests behind
  `rattle-port/*`**: unblock the seven non-H.265 quests
  (kodecs-h264-api-spike.md,
  kodecs-h264-encoder-speed.md,
  h264-streaming-slice-header.md,
  kodecs-rtmp-throughput.md,
  kodecs-srt-zero-copy-ring.md,
  and the completed browser demo quest) plus
  new H.264 encoder work
  (kodecs-h264-main-cabac-encode.md)
  to land in Rust now (or directly in Rattle if the port lands first), and
  migrate whatever lands in Rust into Rattle when each crate's port catches up.
  Keep only the two small `kodecs-h265` bug fixes
  (kodecs-h265-pcm-bounds.md and
  the completed [PPS preservation fix](https://github.com/moq-dev/kodecs/pull/769))
  gated on already-open graduation PR [#642](https://github.com/moq-dev/kodecs/pull/642).
  (Overrides the 2026-12-25 blocking decision above; rejected: dropping the four
  safe-Rust Rattle ports; keeping core rewrites frozen behind `rattle-port/*`;
  re-baselining `#642` for the two H.265 fixes.)

Shared rules for every child quest in this epic:

- **Migrate landed Rust improvements**: if an unblocked Rust feature,
  performance, or API quest lands on `main` ahead of a crate's Rattle port,
  preserve and migrate its behavior, benchmarks, and tests into the `.rt` core
  and thin Rust shell rather than regressing it.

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
- **Hosts**: proving `.rt` edits runs on Linux. Native ARM64 proving is landing in [kixel-ai/rattle2#510](https://github.com/kixel-ai/rattle2/issues/510) via `quest/m19/snek-multi-arch-proving.md`, after which `azure-arm` joins `x86_64` as a peer proving host when the ARM64 snek pin lands.

## Related

- [#556](https://github.com/moq-dev/kodecs/issues/556) - `kodecs-aac` Rattle-first codec (float-DSP spike [kixel-ai/rattle2#352](https://github.com/kixel-ai/rattle2/issues/352) completed in `bbcd7c6a1`)
