# [S] Gate kodecs-nvenc to Linux-only matching sibling FFI crates

## Goal

Gate `kodecs-nvenc` and its FFI dependencies (`cudarc`, `libloading`,
`thiserror`) behind `target_os = "linux"` so non-Linux targets (`wasm32`,
macOS, Windows) compile it as a zero-dependency empty stub matching
`kodecs-vaapi`, `kodecs-alsa`, `kodecs-pipewire`, and `kodecs-v4l`, removing
the `wasm32` compilation break, macOS dependency leak, and dead/misaligned
non-Linux stub paths.

Non-goals: adding macOS/VideoToolbox or Windows/MediaFoundation backends (those
live downstream in `moq-dev/moq`), implementing Vulkan Video (tracked in
[#656](https://github.com/moq-dev/kodecs/issues/656)), or changing the async
pipeline API in PR #639.

## Plan

Decided 2026-12-26 (maintainer-delegated):

- ✅ Gate `kodecs-nvenc` to Linux-only (`#![cfg(target_os = "linux")]` with
  zero-dependency empty stubs off Linux), matching `AGENTS.md`'s classification
  of all five Linux `dlopen`/ioctl driver crates, `kodecs-nvenc/README.md`
  ("Only Linux loads it"), and sibling crates `kodecs-vaapi`, `kodecs-alsa`,
  `kodecs-pipewire`, and `kodecs-v4l` (rejected: adding Windows x86_64 LLP64
  bindings and `nvcuda.dll`/`nvEncodeAPI64.dll`/`nvcuvid.dll` loading —
  `moq-video` uses MediaFoundation on Windows and `#656` tracks cross-platform
  Vulkan Video, so dual-ABI bindgen upkeep would be speculative machinery;
  adding Windows later remains purely additive on top of the Linux gate).

Verified defects on `origin/main`:

- **Unconditional FFI dependencies (`kodecs-nvenc/Cargo.toml:19-24`)**:
  - Unlike `kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, and `kodecs-vaapi`
    (which all gate dependencies under `[target.'cfg(target_os = "linux")'.dependencies]`
    and compile as zero-dependency empty stubs off Linux), `kodecs-nvenc`
    declares `cudarc` and `libloading` unconditionally in `[dependencies]`.
  - Consequence: `kodecs-nvenc` fails to compile on `wasm32-unknown-unknown`
    (where `libloading` has no backend) and pulls `cudarc`, `libloading`, and
    Linux LP64 bindgen tables into macOS and Windows builds only to fail at
    runtime with `LoadError::Library { reason: "no library exists for this platform" }`.
- **Dead non-Linux stubs & Linux-only LP64 layout assumptions
  (`kodecs-nvenc/src/sys/mod.rs:14-18`, `kodecs-nvenc/src/cuda.rs:63-66`,
  `kodecs-nvenc/src/cuvid.rs:227-232`, `kodecs-nvenc/src/encode/api.rs:15-18`,
  `kodecs-nvenc/src/sys/linux_sys/bindgen.sh:113`)**:
  - Off Linux, `CANDIDATES = &[]` guarantees CUDA, NVENC, and NVDEC never load,
    while Linux LP64 `c_ulong` bindgen structs compile on Windows LLP64 with
    layout tests disabled.

Implementation:

1. Move `cudarc`, `libloading`, and `thiserror` under
   `[target.'cfg(target_os = "linux")'.dependencies]` and `kodecs-h264-harness`
   under `[target.'cfg(target_os = "linux")'.dev-dependencies]` in
   `kodecs-nvenc/Cargo.toml`, add `#![cfg(target_os = "linux")]` (plus
   `#![cfg_attr(not(target_os = "linux"), allow(rustdoc::broken_intra_doc_links, reason = "..."))]`
   matching `kodecs-vaapi/src/lib.rs:11-18`) to `kodecs-nvenc/src/lib.rs`, and
   add `#![cfg(target_os = "linux")]` to all three integration test files
   (`kodecs-nvenc/tests/nvdec.rs`, `kodecs-nvenc/tests/nvenc.rs`, and
   `kodecs-nvenc/tests/nvenc_concurrency.rs`, matching `kodecs-alsa/tests/` and
   `kodecs-pipewire/tests/`) so `cargo check --target x86_64-pc-windows-gnu --lib --tests`
   in `just/gate.just` succeeds cleanly.
2. Delete the dead `#[cfg(not(target_os = "linux"))]` `CANDIDATES = &[]`
   branches in `kodecs-nvenc/src/cuda.rs`, `kodecs-nvenc/src/cuvid.rs`, and
   `kodecs-nvenc/src/encode/api.rs`, and simplify `kodecs-nvenc/src/sys/mod.rs`
   and `bindgen.sh:113` comments accordingly.
3. Update `just/gate.just`:
   - Add `*:kodecs-nvenc` to the non-Linux `empty` list in `test-sandboxed`
     (`just/gate.just:327`) alongside `kodecs-alsa`, `kodecs-pipewire`,
     `kodecs-v4l`, and `kodecs-vaapi`.
   - Include `kodecs-nvenc` in the `wasm32-unknown-unknown` empty-stub check
     (coordinating with [wasm32-and-cross-target-compile-gates.md](/quest/m1/wasm32-and-cross-target-compile-gates.md)).
4. Update `kodecs-nvenc/README.md` and `kodecs-nvenc/MIGRATE.md` to state that
   `kodecs-nvenc` is an empty stub off Linux (matching `kodecs-vaapi`). Land
   with a conventional `!` breaking commit subject because non-Linux callers
   can no longer compile against the dead runtime-stub API (coordinate with PR
   #639's breaking release if still open).
5. Verify with `nix develop --command just ci` (including `miri-nvenc`,
   `x86_64-pc-windows-gnu` check/doc, and `wasm32-unknown-unknown` check).

## Hosts

- linux - `just ci`, `miri-nvenc`, `x86_64-pc-windows-gnu`, and `wasm32-unknown-unknown` checks run on Linux

## Related

- [Expand wasm32-unknown-unknown and FFI-stub compile gates in just/gate.just](/quest/m1/wasm32-and-cross-target-compile-gates.md) - checks Linux FFI empty-stub isolation on `wasm32-unknown-unknown`
- [Fix kodecs-nvenc VBR targetQualityLSB bleed, encode capability probes, and retired-decoder drop safety](/quest/m1/nvenc-caps-quality-and-drop-safety.md) - sibling `kodecs-nvenc` parity quest
- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - active PR #639; coordinate to avoid merge churn
- [#656](https://github.com/moq-dev/kodecs/issues/656) - future cross-platform Vulkan Video backend spike
