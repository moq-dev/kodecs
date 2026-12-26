# [M] Gate kodecs-nvenc off wasm32/macOS and settle Windows x86_64 NVENC/NVDEC ABI

## Goal

Stop `kodecs-nvenc` from dragging `cudarc`, `libloading`, and Linux-only
bindgen structs into `wasm32` and macOS builds (breaking `wasm32` compilation),
and settle whether `kodecs-nvenc` supports Windows x86_64 natively via verified
LLP64 bindings and Windows NVIDIA DLLs or becomes a Linux-only empty stub off
Linux matching `kodecs-vaapi`, `kodecs-alsa`, `kodecs-pipewire`, and
`kodecs-v4l`.

Non-goals: adding macOS/VideoToolbox or Windows/MediaFoundation backends (those
live downstream in `moq-dev/moq`), implementing Vulkan Video (tracked in
[#656](https://github.com/moq-dev/kodecs/issues/656)), or changing the async
pipeline API in PR #639.

## Plan

Verified defects on `origin/main`:

- **Unconditional FFI dependencies (`kodecs-nvenc/Cargo.toml:19-24`)**:
  - Unlike `kodecs-alsa`, `kodecs-pipewire`, `kodecs-v4l`, and `kodecs-vaapi`
    (which all gate dependencies under `[target.'cfg(target_os = "linux")'.dependencies]`
    and compile as zero-dependency empty stubs off Linux), `kodecs-nvenc`
    declares `cudarc` and `libloading` unconditionally in `[dependencies]`.
  - Consequence: `kodecs-nvenc` fails to compile on `wasm32-unknown-unknown`
    (where `libloading` has no backend) and pulls `cudarc`, `libloading`, and
    Linux bindgen tables into macOS builds only to fail at runtime with
    `LoadError::Library { reason: "no library exists for this platform" }`.
- **Broken Windows ABI + stubbed loaders (`kodecs-nvenc/src/sys/mod.rs:14-18`,
  `kodecs-nvenc/src/cuda.rs:63-66`, `kodecs-nvenc/src/cuvid.rs:227-232`,
  `kodecs-nvenc/src/encode/api.rs:15-18`,
  `kodecs-nvenc/src/sys/linux_sys/bindgen.sh:113`)**:
  - On Windows x86_64, `kodecs-nvenc` compiles Linux LP64 bindgen definitions
    (`c_ulong` = 64-bit on Linux vs 32-bit on Windows LLP64, which is why
    `bindgen.sh:113` had to disable all layout tests off Linux), uses
    `extern "C"` instead of `extern "system"` for SDK entry points, and sets
    `CANDIDATES = &[]` for CUDA, NVENC, and NVDEC so the crate can never load
    `nvcuda.dll`, `nvEncodeAPI64.dll`, or `nvcuvid.dll` even on a Windows host
    with an NVIDIA GPU.

Implementation (once `## Waiting` settles the Windows scope):

- **If Linux + Windows x86_64 (Recommended)**:
  1. Move `cudarc`, `libloading`, and `thiserror` (and `kodecs-h264-harness` in
     dev-dependencies) under
     `[target.'cfg(any(target_os = "linux", all(target_os = "windows", target_arch = "x86_64")))'.dependencies]`
     and gate `kodecs-nvenc/src/lib.rs` with
     `#![cfg(any(target_os = "linux", all(target_os = "windows", target_arch = "x86_64")))]`
     plus `#![cfg_attr(not(...), doc = "...")]` matching the other FFI crates,
     making `wasm32` and macOS zero-dependency empty stubs.
  2. Fix Windows LLP64 ABI correctness in `src/sys/`:
     - Audit every `c_ulong` / `c_long` field across `cuviddec.rs`, `nvcuvid.rs`,
       and `nvEncodeAPI.rs` against the vendored headers (`src/sys/headers/`)
       for `x86_64-pc-windows-msvc` / `x86_64-pc-windows-gnu`, generating or
       target-gating the Windows struct layouts with enabled `#[cfg(all(test, target_os = "windows", target_arch = "x86_64"))]`
       layout assertions (replacing the Linux-only `#[cfg(target_os = "linux")]`
       blanket in `bindgen.sh:113`).
     - Use `extern "system"` for `NvEncodeAPI`, `CUVID`, and callback function
       pointer types (matching `NVENCAPI` / `CUDAAPI` on Windows and C ABI on
       Linux).
  3. Wire Windows runtime DLL candidates:
     - `cuda.rs`: `["nvcuda.dll"]` on Windows (`["libcuda.so.1", "libcuda.so"]` on Linux).
     - `encode/api.rs`: `["nvEncodeAPI64.dll"]` on Windows x86_64.
     - `cuvid.rs`: `["nvcuvid.dll"]` on Windows.
  4. Update `kodecs-nvenc/README.md`, `kodecs-nvenc/Cargo.toml`
     `[package.metadata.docs.rs]`, and `just/gate.just` so `just check` verifies
     `kodecs-nvenc` compiles cleanly as an empty stub on `wasm32-unknown-unknown`,
     as a full crate on `x86_64-pc-windows-gnu` (already checked) and Linux, and
     passes `just nvidia` on both Linux and Windows NVIDIA hosts.
- **If Linux-only**:
  1. Move `cudarc`, `libloading`, `thiserror`, and `dev-dependencies` under
     `[target.'cfg(target_os = "linux")'.dependencies]` and add
     `#![cfg(target_os = "linux")]` to `kodecs-nvenc/src/lib.rs` matching
     `kodecs-vaapi`, `kodecs-alsa`, `kodecs-pipewire`, and `kodecs-v4l`.
  2. Remove dead `#[cfg(not(target_os = "linux"))]` `CANDIDATES = &[]` stubs in
     `cuda.rs`, `cuvid.rs`, and `encode/api.rs`, update `kodecs-nvenc/README.md`
     and `just/gate.just` (`empty` list on non-Linux, plus `wasm32` stub check),
     and verify `just ci` on Linux and Windows Nightly.

## Waiting

- Maintainer: Which target platforms should `kodecs-nvenc` expose its active API on (with `wasm32` and macOS becoming zero-dependency empty stubs either way)?
  - Linux and Windows x86_64, with verified Windows LLP64 bindings, layout tests, and `nvcuda.dll`/`nvEncodeAPI64.dll`/`nvcuvid.dll` loading (Recommended) - unlocks real NVIDIA hardware encode/decode on Windows RTX hosts while eliminating `libloading`/`cudarc` leaks on `wasm32` and macOS
  - Linux-only empty stub off Linux (matching `kodecs-vaapi`, `kodecs-alsa`, `kodecs-pipewire`, and `kodecs-v4l`) - smallest maintenance surface with zero Windows bindgen upkeep, but drops Windows NVENC/NVDEC support in favor of downstream MediaFoundation or future `kodecs-vkvideo`

## Hosts

- linux - `just ci`, `miri-nvenc`, and `wasm32` / Windows-GNU cross-checks run on Linux
- windows - required to run live NVIDIA hardware tests if Linux + Windows x86_64 is selected

## Related

- [Expand wasm32-unknown-unknown, simd128, no-SSE2, and FFI-stub compile gates in just/gate.just](/quest/m1/wasm32-and-cross-target-compile-gates.md) - adds `kodecs-nvenc` to the `wasm32` empty-stub gate once platform-gated
- [Fix kodecs-nvenc CBR maxBitRate leak, H.265 VUI restriction, capability probes, and retired-decoder drop safety](/quest/m1/nvenc-caps-vui-cbr-and-drop-safety.md) - sibling `kodecs-nvenc` parity quest
- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - active PR #639; coordinate to avoid merge churn
- [#656](https://github.com/moq-dev/kodecs/issues/656) - future cross-platform Vulkan Video backend spike
