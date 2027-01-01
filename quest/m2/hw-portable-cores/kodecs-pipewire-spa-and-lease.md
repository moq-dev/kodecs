# [M] Port kodecs-pipewire SPA pod wire codec, format params, keys, and buffer-lease state into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-pipewire` — the SPA pod binary
TLV serializer/deserializer (`spa/pod/*.rs`), SPA audio/video format parameter
builders and parsers (`spa/param/format.rs`, `spa/param/audio/*.rs`,
`spa/param/video/*.rs`, `spa/buffer/meta.rs`), the buffer-lease state machine
(`buffer/lease.rs` 184 LOC), and property key/permission tables (`keys.rs` 514
LOC, `permissions.rs` 68 LOC) — into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), proving
bounds-safe SPA pod parsing and leak-free lease accounting ahead of
[linux-pipewire-driver](/quest/m3/hw-rattle-drivers/linux-pipewire-driver.md).

Non-goals: rewriting `libpipewire` `dlopen` FFI, `sys.rs`/`spa/sys.rs`, loop,
proxy, registry, or stream callbacks (owned by
[linux-pipewire-driver](/quest/m3/hw-rattle-drivers/linux-pipewire-driver.md));
breaking `kodecs-pipewire` public semver or libpipewire 1.0 compatibility.

## Plan

1. **Add `kodecs-pipewire` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port SPA pod binary wire reading/writing (`spa/pod/frame.rs`,
     `spa/pod/mod.rs`, and pod builders/parsers) into `.rt`, proving alignment,
     nesting-depth, and slice bounds statically (backed by the existing
     `spa_pod` fuzz target).
   - Port SPA format/audio/video param encoding/decoding (`spa/param/*`),
     `buffer/lease.rs` lease state machine (verified by existing
     `buffer/lease/model.rs` `klaw` model), `keys.rs`, and `permissions.rs`
     into `.rt`.
   - Update `quest.toml` (`rattle`, `rattle-package`, `miri-pipewire`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-pipewire/mir/`
     records.
   - Run `nix develop --command just ci`, `just miri kodecs-pipewire`,
     `just pipewire-1_0`, `just sanitize` (PipeWire live daemon),
     `just semver kodecs-pipewire`, and `just rattle-package kodecs-pipewire`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-pipewire`, `just pipewire-1_0`, `just semver kodecs-pipewire`, and `just rattle-package kodecs-pipewire`.

## Related

- [linux-pipewire-driver](/quest/m3/hw-rattle-drivers/linux-pipewire-driver.md) - Phase 2 rewrite of `libpipewire` FFI and callbacks into Rattle
