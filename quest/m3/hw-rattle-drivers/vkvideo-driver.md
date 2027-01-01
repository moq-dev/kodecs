# [M] Rewrite kodecs-vkvideo Vulkan loader and command-buffer FFI driver into native Rattle

## Goal

Replace the remaining Rust Vulkan FFI shell in `kodecs-vkvideo` (`device.rs`
463 LOC, `session.rs` 604 LOC, `encoder.rs` 608 LOC, `resources.rs` 339 LOC,
`import.rs` 537 LOC, `convert.rs` 337 LOC, `mock.rs` 1,715 LOC — dropping
`ash`, `bytes`, `thiserror`, and `tracing`) with a cross-platform Linux +
Windows native Rattle Vulkan Video driver using runtime-loaded `libvulkan.so.1`
/ `vulkan-1.dll` + `vkGetInstanceProcAddr` / `vkGetDeviceProcAddr` (`extern "system"`
for Windows `VKAPI_CALL`), published to crates.io via `snek`/`mir2rs` with zero
hand-written `src/*.rs`.

Non-goals: adding a Vulkan SDK build dependency; dropping Vulkan validation
layer checks (`just vkvideo`) or external Vulkan image / DMA-BUF import;
skipping fence synchronization before resource destruction on error paths and
`Drop`.

## Plan

1. **Port cross-platform Vulkan loader and video command recording into Rattle**:
   - Replace `ash` with compact Rattle Vulkan 1.3 + `VK_KHR_video_*` struct
     and `extern "system" fn` dispatch-table bindings loaded at runtime via
     `dlopen` (Linux) / `LoadLibraryW` (Windows) + `vkGetInstanceProcAddr`,
     recording foreign calls in `imports.axioms`.
   - Port `Device`, `Session`, `Encoder` (and `Decoder` once
     [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) lands),
     `Resources` (fence-before-free linear handle ownership), `import` (Unix
     DMA-BUF / external Vulkan image), `convert` (compute/copy NV12 upload),
     and the scripted `mock` Vulkan driver into `.rt`.
   - Delete `kodecs-vkvideo/src/*.rs` and remove `ash`, `bytes`, `thiserror`,
     and `tracing` from `kodecs-vkvideo/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-vkvideo/mir/` records.
   - Run `nix develop --command just ci` (including Windows cross-check),
     `just vkvideo` (with Vulkan validation layers enabled), `just sanitize`,
     `just semver kodecs-vkvideo`, and `just rattle-package kodecs-vkvideo`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just vkvideo`, `just sanitize`, and `just rattle-package`.
- windows - verify Windows `vulkan-1.dll` `extern "system"` ABI and live Vulkan Video tests where available.

## Required

- [kodecs-vkvideo-core](/quest/m2/hw-portable-cores/kodecs-vkvideo-core.md) - extracts portable Vulkan Video codec params and session scheduling into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`extern "system"` + indirect C fn-ptr FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (multi-OS `#[cfg(target_os = ...)]` + `dlopen`/`LoadLibrary`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + platform-gated shim materialization) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`

## Related

- [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) - `m3` H.264/H.265 decode expansion on `kodecs-vkvideo`
