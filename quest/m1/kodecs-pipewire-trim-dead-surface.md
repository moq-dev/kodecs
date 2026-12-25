# [M] Trim kodecs-pipewire's dead fork surface before MoQ adopts it

## Goal

Delete ~1.4k LoC of unused `pipewire-rs` fork baggage from `kodecs-pipewire` while zero crates depend on it: inline internal `pub(crate)` `*/box_.rs` wrappers, delete uncalled `ContextWeak`/`CoreWeak` and `Permission` / `Client` permission-management methods (keeping `MainLoopWeak`, `StreamWeak`, `RegistryWeak`, and `PermissionFlags` used by callbacks and `GlobalObject::permissions`), replace 162 `LazyLock` `keys` statics (and their 210 `PW_KEY_*` bindgen arrays) with plain `pub const &str` constants, and prune ~250 esoteric SPA format constants while keeping the `Client`/`Link`/`Metadata`/`Node`/`Stream`/`Pod` surface `moq-audio` and `moq-video` use.

Non-goals: direction-typed `InputStream`/`OutputStream` and removing raw-pointer stream callbacks (owned by [kodecs-pipewire-api-spike](/quest/m1/kodecs-pipewire-api-spike.md)), or fallible loop source constructors ([kodecs-pipewire-fallible-api](/quest/m2/kodecs-pipewire-fallible-api.md)).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit):

- ✅ Trim dead `pipewire-rs` surfaces (`*/box_.rs`, uncalled `ContextWeak`/`CoreWeak`, `Permission` + `Client` permission RPCs, `LazyLock` `keys.rs`, unused SPA format constants) in `m1` before `moq-dev/moq` adopts `kodecs-pipewire`, keeping `MainLoopWeak`/`StreamWeak`/`RegistryWeak`, `PermissionFlags`, and the `Client`/`Link`/`Metadata`/`Node`/`Stream`/`Pod` surface `moq-audio` and `moq-video` actually call (rejected: deleting only internal `*/box_.rs`; keeping `Permission` RPCs and 162 `LazyLock` keys).

Changes:

1. **Inline internal `pub(crate)` `*/box_.rs` wrappers** (`src/{context,core,registry,stream}/box_.rs`, 266 LoC):
   - Delete all four private `*Box` files (public `*Box` was already dropped per `src/lib.rs`) and own the raw pointer + deferred `teardown::destroy` directly inside `*Rc` (matching `main_loop/rc.rs`).
2. **Delete uncalled `ContextWeak`/`CoreWeak` and client permission RPCs**:
   - Delete `ContextWeak` (`src/context/rc.rs`) and `CoreWeak` (`src/core/rc.rs`), which have zero callers in `kodecs-pipewire` or `moq-dev/moq`. Keep `MainLoopWeak` (used by `moq-audio` and loop-quit callbacks), `StreamWeak` (used by `StreamRc::new` to requeue leased buffers and by `moq-video`), and `RegistryWeak` (used by registry callbacks).
   - Keep `PermissionFlags` (used by `GlobalObject::permissions` in `src/registry/mod.rs:244,263` and `Node`/`Metadata` docs). Delete only `Permission` (`src/permissions.rs:29-68`), `Client::{get_permissions, update_permissions}`, the client `permissions` event, and `pw_permission` from `bindgen.sh`/`src/sys.rs`.
3. **Replace `keys.rs`'s 162 `LazyLock<&'static str>` statics with plain `pub const &str`**:
   - Remove the `key_constant!` `LazyLock` + `unsafe { CStr::from_bytes_with_nul_unchecked }` macro in `src/keys.rs` (514 LoC) and remove `PW_KEY_*` from `bindgen.sh`'s allowlist (cutting ~210 lines from `src/sys.rs`).
   - Keep plain `pub const &str` constants for PipeWire streaming, registry discovery, linking, and media properties — covering all 19 keys used by `moq-audio` and `moq-video` (`AUDIO_CHANNEL`, `CLIENT_ID`, `LINK_INPUT_NODE`, `LINK_INPUT_PORT`, `LINK_OUTPUT_NODE`, `LINK_OUTPUT_PORT`, `MEDIA_CATEGORY`, `MEDIA_CLASS`, `MEDIA_ROLE`, `MEDIA_TYPE`, `NODE_ALWAYS_PROCESS`, `NODE_AUTOCONNECT`, `NODE_DONT_RECONNECT`, `NODE_ID`, `NODE_NAME`, `NODE_WANT_DRIVER`, `OBJECT_LINGER`, `PORT_DIRECTION`, `STREAM_CAPTURE_SINK`) plus standard core/stream/device keys (`APP_NAME`, `APP_ID`, `NODE_DESCRIPTION`, `NODE_NICK`, `TARGET_OBJECT`, `STREAM_IS_LIVE`, `AUDIO_CHANNELS`, `AUDIO_RATE`, `REMOTE_NAME`), dropping deprecated and daemon-internal keys (`PW_KEY_MODULE_DEPRECATED`, `PW_KEY_CPU_*`, `PW_KEY_CONFIG_*`, etc.).
4. **Trim esoteric SPA format constants**:
   - In `src/spa/param/video/raw.rs` (622 LoC) and `src/spa/param/audio/mod.rs` (285 LoC), prune obscure/legacy format constants (e.g., planar 12-bit BE, paletted `RGB8P`, `v210`/`v216`, `UYVP`, 24-in-32 big-endian audio variants) down to common video (`Unknown`, `Encoded`, `I420`, `YV12`, `NV12`, `NV21`, `YUY2`, `UYVY`, `RGBA`, `RGBx`, `BGRA`, `BGRx`, `ARGB`, `xRGB`, `ABGR`, `xBGR`, `RGB`, `BGR`, `GRAY8`, `P010`, `I420_10LE`, `Y444`) and audio (`Unknown`, `Encoded`, `S8`, `U8`, `S16LE`, `S16BE`, `S24LE`, `S32LE`, `F32LE`, `F64LE`, `S16P`, `S32P`, `F32P`, `F64P`) formats, keeping `VideoFormat(pub u32)` and `AudioFormat(pub u32)` so any raw SPA ID still round-trips.
   - Regenerate `src/sys.rs` / `src/spa/sys.rs` with `./bindgen.sh` if needed, preserving `#288` x86_64 layout assertions.
5. **Verify**:
   - Update `src/tests.rs` and `MIGRATE.md`; run `nix develop --command just ci`, `just miri`, `just sanitize`, and `just pipewire-1_0`.
   - Smoke-check `moq-audio/src/capture/pipewire.rs` and `moq-video/src/capture/pipewire.rs` against the trimmed key/format constants (noting that callers switch `*keys::FOO` to `keys::FOO` once `LazyLock` is gone).

## Hosts

- linux - `kodecs-pipewire` is Linux-only (`just miri`, `just sanitize`, `just pipewire-1_0`)

## Related

- [Spike: Tighten kodecs-pipewire's stream and buffer API before MoQ adopts it](/quest/m1/kodecs-pipewire-api-spike.md) - complementary direction-typed stream/buffer spike that can run independently
- [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553) - trims redundant per-setter doctests in `kodecs-pipewire`
