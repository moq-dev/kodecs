# [M] Rewrite kodecs-nvenc CUDA/NVENC/NVDEC FFI driver and bindings into native Rattle

## Goal

Replace the remaining Linux Rust FFI shell and 22.7 kLoC bindgen tables in
`kodecs-nvenc` (`sys/linux_sys/{nvEncodeAPI,cuviddec,nvcuvid}.rs` 22,711 LOC
with 10 C unions, `sys/{guid,version}.rs` ABI constants, `cuda.rs`,
`cuda/device.rs`, `loader.rs`, `encode.rs`, `encode/session.rs`,
`encode/config.rs` public types and preset, profile and VUI assignments,
`result.rs` public errors and their named NVENC constants, `decode.rs`,
`decode/state.rs` callbacks, `decode/hardware.rs`, and mock drivers) with
a pure native Rattle zero-header driver core (runtime `dlopen` of `libcuda`,
`libnvcuvid`, and `libnvidia-encode`, compact Rattle `#[repr(C)]` struct/union
ABI declarations, zero build-time NVIDIA SDK headers or C compiler), published
to crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs`.

Non-goals: adding build-time CUDA, Video Codec SDK header, or C compiler
dependencies; breaking zero-copy NV12 `cuda::Buffer` sharing between NVDEC and
NVENC or Ada+ AV1 encode ([nvenc-av1-encode](/quest/m3/nvenc-av1-encode.md));
weakening CUDA context/stream synchronization on error paths and `Drop`.

## Plan

1. **Port CUDA, NVENC, and NVDEC `dlopen` bindings and sessions into native Rattle**:
   - Replace `cudarc` and the 22.7 kLoC `sys/linux_sys/*.rs` bindgen dumps
     with compact Rattle `#[repr(C)]` struct/union ABI declarations (packing
     bitfields directly in `.rt` with zero C compilation) and runtime `dlopen`
     of `libcuda.so.1`, `libnvcuvid.so.1`, and `libnvidia-encode.so.1`,
     recording all calls in `imports.axioms`.
   - Move GUIDs, versions, C configuration writes and named error constants
     with those declarations. Reuse the portable core's quantizer checks,
     GOP and IDR period, bitrate scaling and status classification directly.
   - Port `cuda::Device`/`Buffer`, NVENC encode session (AVC, HEVC, and AV1
     once [nvenc-av1-encode](/quest/m3/nvenc-av1-encode.md) lands), NVDEC
     decode session (AVC, HEVC, AV1) including parser callbacks, and offline
     mock drivers into `.rt`, proving CUDA/encoder resource cleanup and
     synchronization before free via linear types.
   - Delete `kodecs-nvenc/src/*.rs` and remove `cudarc`, `libloading`, and
     `thiserror` from `kodecs-nvenc/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-nvenc/mir/`
     records.
   - Run `nix develop --command just ci`, `just nvidia` (NVIDIA GPU tests),
     `just sanitize`, `just semver kodecs-nvenc`, and
     `just rattle-package kodecs-nvenc`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just nvidia`, `just sanitize`, `just semver`, and `just rattle-package`.

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`union` / indirect C fn-ptr FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (`#[cfg(target_os = ...)]`, `dlopen`/`dlsym`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + C-shim materialization) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`

## Related

- [nvenc-av1-encode](/quest/m3/nvenc-av1-encode.md) - Ada+ AV1 encode expansion on `kodecs-nvenc`
