# [M] Rewrite kodecs-alsa and kodecs-v4l Linux FFI driver layers into native Rattle

## Goal

Replace the remaining Linux Rust FFI shells in `kodecs-alsa` (`alsa.rs` 1,710
LOC, `loader.rs` 112 LOC, `poll.rs` 119 LOC, `ctl.rs` 81 LOC, `pcm.rs`,
`mock.rs` 1,401 LOC — dropping `libc`, `libloading`, and `bitflags`) and `kodecs-v4l`
(`sys/videodev2.rs` 1,225 LOC with 21 C unions, `device.rs` 396 LOC,
`io/mmap/{arena,stream}.rs` 541 LOC, `v4l2/vidioc.rs` 118 LOC, `m2m/mod.rs`
529 LOC, `v4l2/api/mock/*` — dropping `libc` and `bitflags`) with native Rattle
`#[cfg(target_os = "linux")]` driver modules using direct zero-header Rattle
Linux syscalls (`ioctl`, file/device `mmap`, `poll`), `dlopen`/`dlsym`, and
`#[repr(C)] union`, publishing both crates to crates.io via `snek`/`mir2rs`
with zero hand-written `src/*.rs` and zero build-time C toolchain requirement.

Non-goals: adding build-time `libasound`, Linux kernel header, or C compiler
dependencies; breaking cross-OS compilation stubs. (Dropping `libc::pollfd`
and `bitflags` from public signatures is an intentional `0.x` breaking change
marked `!` with zero-dependency `#[repr(C)] PollFd` and native Rattle flag
types matching identical bit layouts.)

## Plan

1. **Port `kodecs-alsa` driver (`libasound.so.2` `dlopen` + `poll`) to Rattle**:
   - Port runtime `libasound.so.2` dynamic symbol table loading (`KODECS_LIBASOUND`
     override + soname fallback), PCM open/hw_params/sw_params/read/write/
     recover/drop, `poll`, `ctl`, and in-memory mock driver into `.rt` with
     explicit `imports.axioms` and linear handle ownership.
   - Delete `kodecs-alsa/src/*.rs` and remove `libc`, `libloading`, and
     `bitflags` from `kodecs-alsa/Cargo.toml`.
2. **Port `kodecs-v4l` Linux kernel `ioctl`/`mmap`/`poll` driver to Rattle**:
   - Port `videodev2` ABI structs/unions, `VIDIOC_*` ioctl wrappers,
     `mmap`/`munmap` DMA buffer arena ownership (fenced/unmapped on error and
     `Drop`), camera capture, M2M codec session, and offline vivid/vicodec
     mock drivers into `.rt` with explicit `imports.axioms`.
   - Delete `kodecs-v4l/src/*.rs` and remove `libc` and `bitflags` from
     `kodecs-v4l/Cargo.toml`.
3. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `mir/` records.
   - Replace `kodecs-alsa`'s `libc::pollfd` re-export (`src/poll.rs:5`) with a
     layout-compatible `#[repr(C)] pub struct PollFd { pub fd: i32, pub events: i16, pub revents: i16 }`
     and replace `bitflags!` public types in both `kodecs-alsa` and `kodecs-v4l`
     with native Rattle flag structs carrying identical bit masks, marking the
     PR `!` for the intentional `0.x` semver bump.
   - Run `nix develop --command just ci`, `just test-host` (ALSA null PCM),
     `just v4l2` (`vivid`/`vicodec`), `just sanitize`, and
     `just rattle-package kodecs-alsa kodecs-v4l`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just test-host`, `just v4l2`, `just sanitize`, `just semver`, and `just rattle-package`.

## Required

- [kodecs-alsa-core](/quest/m2/hw-portable-cores/kodecs-alsa-core.md) - extracts portable ALSA PCM/timestamp logic into `.rt` first
- [kodecs-v4l-core](/quest/m2/hw-portable-cores/kodecs-v4l-core.md) - extracts portable V4L2 format/layout/M2M queue logic into `.rt` first

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`union` / indirect C fn-ptr FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (`#[cfg(target_os = ...)]`, Linux `ioctl`/`mmap`/`poll`, `dlopen`/`dlsym`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + C-shim materialization) and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 934 -R kixel-ai/snek --json state` and `snek.toml`
