# [M] Rewrite kodecs-pipewire Linux FFI driver and callbacks into native Rattle

## Goal

Replace the remaining Linux Rust FFI shell in `kodecs-pipewire`
(`sys.rs` 1,547 LOC, `spa/sys.rs` 1,624 LOC, `loader.rs` 151 LOC,
`stream/mod.rs` 1,061 LOC, `loop_/mod.rs` 429 LOC, `main_loop/*`, `core/*`,
`context/*`, `proxy.rs` 423 LOC, `node.rs` 446 LOC, `client.rs` 356 LOC,
`registry/*`, `link.rs` 268 LOC, `metadata.rs` 227 LOC, `channel.rs` 272 LOC,
`listener.rs` 144 LOC, `properties/*`, `buffer.rs` 200 LOC — dropping `libc`,
`libloading`, and `bitflags`) with a pure native Rattle zero-header driver core
(runtime `dlopen` of `libpipewire-0.3.so.0`, direct `extern "C"` function-pointer
calls for SPA interface vtables, and Rattle `extern "C"` callbacks), published
to crates.io via `snek`/`mir2rs` with zero hand-written `src/*.rs` and zero
build-time C compiler or PipeWire header dependencies.

Non-goals: adding build-time PipeWire C header or C compiler dependencies;
breaking `libpipewire 1.0` compatibility (`just pipewire-1_0`) or listener/
buffer-lease soundness. (Replacing `bitflags!` public types with native Rattle
flag structs is an intentional `0.x` breaking change marked `!`.)

## Plan

1. **Port PipeWire `dlopen`, SPA hook vtables, and object lifecycles into native Rattle**:
   - Port runtime `libpipewire-0.3.so.0` loading (`KODECS_LIBPIPEWIRE` override
     + soname fallback), `MainLoop`, `Loop`, `Context`, `Core`, `Registry`,
     `Proxy`, `Node`, `Client`, `Link`, `Metadata`, `Stream`, `Properties`, and
     `Channel` into `.rt` with linear ownership proving listener hooks are
     unregistered before teardown regardless of drop order.
   - Bind SPA inline method vtables (`spa_interface_call`) and property calls
     directly via Rattle `#[repr(C)]` vtable structs + indirect `extern "C" fn`
     pointers (`kixel-ai/rattle#240`), with every foreign symbol declared in
     `imports.axioms` and zero build-time C compilation.
   - Move `keys.rs` and `permissions.rs` with the C string and bitflag types
     that expose them. Phase 1 kept the public constants in Rust to avoid
     duplicating tables across the language boundary. Retire the remaining
     Rust SPA value conversions, range accessors and C record views with
     those public types.
   - Replace `bitflags!` public types with native Rattle flag structs with
     identical bit values (marking the PR `!` for `0.x`), delete
     `kodecs-pipewire/src/*.rs`, and remove `libc`, `libloading`, and
     `bitflags` from `kodecs-pipewire/Cargo.toml`.
2. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-pipewire/mir/`
     records.
   - Run `nix develop --command just ci`, `just test-host` (private PipeWire
     daemon), `just pipewire-1_0`, `just sanitize` (ASan/LSan against live
     daemon), and `just rattle-package kodecs-pipewire`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just test-host`, `just pipewire-1_0`, `just sanitize`, `just semver`, and `just rattle-package`.

## Waiting

- kixel-ai/rattle: [kixel-ai/rattle#240](https://github.com/kixel-ai/rattle/issues/240) (`union` / indirect C fn-ptr FFI) and [kixel-ai/rattle#241](https://github.com/kixel-ai/rattle/issues/241) (`#[cfg(target_os = ...)]`, `mmap`, `dlopen`/`dlsym`); verify with `gh issue view 240 241 -R kixel-ai/rattle --json state`
- kixel-ai/snek: [kixel-ai/snek#932](https://github.com/kixel-ai/snek/issues/932) (`mir2rs` `[foreign]` + C-shim materialization), [kixel-ai/snek#933](https://github.com/kixel-ai/snek/issues/933) (`std::thread` for loop channels if needed), and [kixel-ai/snek#934](https://github.com/kixel-ai/snek/issues/934) (direct crate-surface emission) pinned in root `snek.toml`; verify with `gh issue view 932 933 934 -R kixel-ai/snek --json state` and `snek.toml`
