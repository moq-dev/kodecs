# Rewrite all 9 hardware and OS driver crates into native Rattle zero-header FFI

## Goal

Replace all remaining Rust FFI shells, `unsafe` driver wrappers, `bindgen`
tables, and Rust OS/FFI crate dependencies (`libc`, `libloading`, `cudarc`,
`ash`, `ndk-sys`, `windows`/`windows-core`, `objc2-*`, `bitflags`) across all 9
hardware/OS crates (`kodecs-alsa`, `kodecs-v4l`, `kodecs-pipewire`,
`kodecs-vaapi`, `kodecs-nvenc`, `kodecs-vkvideo`, `kodecs-mediacodec`,
`kodecs-videotoolbox`, `kodecs-mediafoundation`) with pure native Rattle driver
cores using direct zero-C-header `extern "C"` / `extern "system"` / `#[link]`
bindings (linear handle ownership + `imports.axioms`), so downstream
`cargo build` of materialized crates.io packages needs **zero** C/C++ compiler
or OS SDK headers (matching `AGENTS.md`).

Non-goals: compiling C/C++/Objective-C shim files during downstream
`cargo build` or requiring system C/SDK headers (if a specific OS ABI later
proves unable to bind cleanly via direct `extern "C"` / `extern "system"`,
that requires an explicit maintainer decision before adding a C toolchain build
step); weakening GPU/DMA/callback fencing on error paths and `Drop`
(`AGENTS.md`); or skipping native hardware/mock/sanitizer verification.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` full Rattle/snek rewrite):

- ✅ Gate Phase-2 hardware driver rewrites cleanly on Phase-1 portable cores
  ([hw-portable-cores](/quest/m2/hw-portable-cores/README.md)) and the four
  verified upstream FFI/platform issues:
  - [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240)
    (`union`, `extern "system"`, `#[link]`, C fn-ptr/variadic FFI, volatile ops)
  - [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241)
    (multi-OS `#![targets(...)]` / `#[cfg(target_os = ...)]`, Linux
    `ioctl`/`mmap`/`poll`, dynamic loader `dlopen`/`dlsym` & `LoadLibrary`)
  - [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932)
    (`mir2rs` `[foreign]` / `extern "C"` / `extern "system"` / `#[link]`
    emission in materialized crates.io packages)
  - [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934)
    (`mir2rs` direct Rust crate-surface emission)

Shared rules for every child quest:

- Bind OS/GPU ABIs directly in `.rt` via `extern "C"` / `extern "system"` /
  `#[link]` / runtime `dlopen`/`LoadLibrary` with **zero** build-time C/C++
  compiler or OS SDK headers required by downstream `cargo build`.
- Where removing third-party public interop dependencies (`libc::pollfd`,
  `bitflags`, `windows::ID3D11Device`, `objc2::CFRetained<CVPixelBuffer>`)
  changes a crate's public signature, replace them with clean, zero-dependency
  typed/raw-handle interop APIs (`0.x` breaking PR marked `!`, per `VISION.md`).
- Prove all resource/slot/fence lifecycles via Rattle linear types and state
  invariants, recording every foreign C/OS call explicitly in `imports.axioms`
  with honest `conditional` provenance.
- Keep `Drop` and error-path fencing airtight: sync/fence in-flight GPU, DMA,
  and callback lifetimes before freeing or reusing memory and never leak
  slots/surfaces on recoverable driver errors.
- Retain offline mock-driver tests, ASan/UBSan/LSan (`just sanitize`), Miri
  (where applicable), `just rattle-package` offline crates.io checks, and live
  hardware recipes (`just v4l2`, `just pipewire-1_0`, `just vaapi`,
  `just nvidia`, `just vkvideo`, `just videotoolbox`, Android/Windows live
  tests).
