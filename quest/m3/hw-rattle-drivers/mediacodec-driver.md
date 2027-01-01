# [M] Rewrite kodecs-mediacodec Android NDK FFI driver into native Rattle

## Goal

Replace the remaining Android Rust FFI shell in `kodecs-mediacodec`
(`android/ffi.rs` 533 LOC, `android.rs` 509 LOC, `unsupported.rs` 68 LOC —
dropping `ndk-sys` and `bytes`) with a native Rattle driver module
(`#[cfg(target_os = "android")]` binding Android API 28+ `AMediaCodec`,
`AMediaFormat`, `AImageReader`, and `AHardwareBuffer` directly via `extern "C"`
/ `dlopen` of `libmediandk.so` and `libandroid.so` with zero build-time NDK C
headers or C compiler, plus an unconditional non-Android stub), published to
crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs`.

Non-goals: dropping API 28+ `AHardwareBuffer` zero-copy output or the Codec2
stride/slice-height fail-closed guard; breaking `aarch64-linux-android` cross-
compilation or non-Android host compilation.

## Plan

1. **Port Android MediaCodec NDK FFI bindings into Rattle**:
   - Port linear ownership wrappers for `AMediaCodec`, `AMediaFormat`,
     `AImageReader`, `AImage`, and `AHardwareBuffer` (`android/ffi.rs`,
     `android.rs`) into `.rt` with explicit `imports.axioms`, guaranteeing
     `AMediaCodec_stop`/`delete` and buffer release on every error path and
     `Drop`.
   - Gate the Android NDK calls behind `#[cfg(target_os = "android")]` with
     typed `Unsupported` stubs on other targets, deleting `kodecs-mediacodec/src/*.rs`
     and removing `ndk-sys` and `bytes` from `kodecs-mediacodec/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed
     `kodecs-mediacodec/mir/` records.
   - Run `nix develop --command just ci` (including `aarch64-linux-android`
     build), `just rattle-package kodecs-mediacodec`, and Android API 28+
     device/emulator tests where available.

## Hosts

- linux - run `just rattle-prove`, `just ci` (including `aarch64-linux-android`), `just rattle-package kodecs-mediacodec`, and Android device tests where available.

## Required

- [kodecs-mediacodec-core](/quest/m2/hw-portable-cores/kodecs-mediacodec-core.md) - extracts portable state machine and picture layout arithmetic into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (C FFI primitives) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (multi-OS `#[cfg(target_os = "android")]` + `dlopen`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + platform-gated shim materialization) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`
