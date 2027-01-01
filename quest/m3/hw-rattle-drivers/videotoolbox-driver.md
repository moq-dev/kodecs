# [M] Rewrite kodecs-videotoolbox Apple VideoToolbox FFI driver into native Rattle

## Goal

Replace the remaining Apple Rust FFI shell in `kodecs-videotoolbox`
(`apple/encode.rs` 317 LOC, `apple/decode.rs` 259 LOC, `apple/pixel.rs` 174
LOC, `apple/mod.rs` 67 LOC — dropping all four `objc2-*` crates and
`thiserror`) with a pure native Rattle zero-header driver module
(`#[cfg(target_vendor = "apple")]`) using direct `#[link(name = "...", kind = "framework")]`
`extern "C"` declarations for Apple's C APIs (`VideoToolbox`, `CoreVideo`,
`CoreMedia`, and `CoreFoundation` — plain C functions with zero Objective-C
runtime and zero build-time C/ObjC compilation or Apple SDK headers),
published to crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs`.

Non-goals: requiring a C/ObjC compiler or Apple SDK headers during downstream
`cargo build` (keep cross-compiling builds working); dropping macOS or iOS
support, retained NV12 `CVPixelBuffer` surfaces, or synchronous
completion-callback fencing on error paths and `Drop`. (Replacing
`objc2::CFRetained<CVPixelBuffer>` in `PixelBuffer::import` with a
zero-dependency opaque/raw `CVPixelBufferRef` interop handle is an intentional
`0.x` breaking change marked `!`.)

## Plan

1. **Port Apple `VideoToolbox`/`CoreVideo`/`CoreMedia` driver directly into native Rattle**:
   - Declare the needed Apple C framework symbols (`VTCompressionSession*`,
     `VTDecompressionSession*`, `CVPixelBuffer*`, `CMSampleBuffer*`,
     `CMVideoFormatDescription*`, `CF*` retain/release/dictionary) directly in
     `.rt` via `#[cfg(target_vendor = "apple")]` `#[link(name = ..., kind = "framework")]`
     `extern "C"` blocks (zero `.c` compilation or SDK headers), with explicit
     `imports.axioms`.
   - Port `apple/{encode,decode,pixel,mod}.rs` into `.rt` with linear handle
     ownership (`VTCompressionSessionInvalidate`/`VTDecompressionSessionWaitForAsynchronousFrames`
     guaranteed before `CFRelease` on every error path and `Drop`) and replace
     `PixelBuffer::import`'s `CFRetained<CVPixelBuffer>` parameter with a
     zero-dependency raw/opaque `CVPixelBufferRef` interop handle (marking the
     PR `!` for `0.x`).
   - Delete `kodecs-videotoolbox/src/*.rs` and remove `objc2-core-foundation`,
     `objc2-core-media`, `objc2-core-video`, `objc2-video-toolbox`, and
     `thiserror` from `kodecs-videotoolbox/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux or ARM64 macOS and commit refreshed
     `kodecs-videotoolbox/mir/` records.
   - Run `nix develop --command just ci` (including `aarch64-apple-darwin`
     cross-check without Apple SDK headers),
     `just rattle-package kodecs-videotoolbox`, and
     `just videotoolbox --include-ignored` on Apple Silicon macOS.

## Hosts

- linux - run `just rattle-prove`, `just ci`, and `just rattle-package kodecs-videotoolbox`.
- macos - run `just videotoolbox --include-ignored` on Apple Silicon to verify live hardware H.264/H.265 round trips and framework linking.

## Required

- [kodecs-videotoolbox-core](/quest/m2/hw-portable-cores/kodecs-videotoolbox-core.md) - extracts portable framing/config/stream/order/sink logic into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`#[link]` + indirect C fn-ptr/callback FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (multi-OS `#![targets(...)]` / `#[cfg(target_vendor = "apple")]`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + `#[link]` framework emission in materialized crates.io packages) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`
