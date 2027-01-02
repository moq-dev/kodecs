# [M] Rewrite kodecs-vaapi libva FFI driver and bindings into native Rattle

## Goal

Replace the remaining Linux Rust FFI shell and 16.6 kLoC bindgen table in
`kodecs-vaapi` (`bindings/libva.rs` 16,643 LOC with 37 C unions, `display.rs`
420 LOC, `dmabuf.rs` 514 LOC, `buffer.rs` 272 LOC, `surface.rs`, `image.rs`,
`picture.rs`, `api.rs`, `mock.rs` 1,414 LOC, and the FFI calls in `decode*.rs`,
`encode*.rs`, `vpp.rs` — dropping `libloading`, `bitflags`, `thiserror`,
`tracing`) with a pure native Rattle zero-header driver core (runtime `dlopen`
of `libva.so.2` / `libva-drm.so.2`, compact Rattle `#[repr(C)]` struct/union
ABI declarations, zero build-time `libva` headers or C compiler), published to
crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs`.

Non-goals: adding build-time `libva` header or C compiler dependencies;
breaking Intel/AMD H.264/H.265 decode, H.264/H.265/AV1 encode, or DMA-BUF
import; weakening surface/buffer sync fencing on error paths and `Drop`.

## Plan

1. **Port `libva` / `libva-drm` `dlopen` bindings and session driver into native Rattle**:
   - Replace the 16.6 kLoC `bindings/libva.rs` bindgen dump with compact
     Rattle `#[repr(C)]` struct/union ABI declarations covering only the VA-API
     surface actually called (packing bitfields explicitly in `.rt` with zero
     C compilation), with explicit `imports.axioms`.
   - Port `Display`, `Context`, `Config`, `Surface`, `Image`, `Buffer`,
     DMA-BUF fd import/export, VPP, encode/decode submission (`vaBeginPicture`/
     `vaRenderPicture`/`vaEndPicture`/`vaSyncSurface`), and offline `mock`
     driver into `.rt`, enforcing sync-before-free on every error path and
     `Drop` via linear handles.
   - Delete `kodecs-vaapi/src/*.rs` and drop `libloading`, `bitflags`,
     `thiserror`, and `tracing` from `kodecs-vaapi/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-vaapi/mir/`
     records.
   - Run `nix develop --command just ci`, `just vaapi` (Intel and AMD GPUs),
     `just sanitize`, `just semver kodecs-vaapi`, and
     `just rattle-package kodecs-vaapi`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just vaapi`, `just sanitize`, `just semver`, and `just rattle-package`.

## Required

- [kodecs-vaapi-core](/quest/m2/hw-portable-cores/kodecs-vaapi-core.md) - extracts VA-API picture/slice packing, AV1 OBU headers, and surface-pool state into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`union` / indirect C fn-ptr FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (`#[cfg(target_os = ...)]`, `dlopen`/`dlsym`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` / direct `extern "C"` emission in materialized packages) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`
