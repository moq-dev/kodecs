# [S] Port kodecs-v4l portable format, plane layout, capability, control, and M2M queue logic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-v4l` (`m2m/format.rs` 191 LOC,
`m2m/layout.rs` 144 LOC, `m2m/queue.rs` 247 LOC, `format/mod.rs` 273 LOC,
`control.rs` 226 LOC, `capability.rs` 152 LOC, `buffer.rs` 124 LOC,
`framesize.rs` 118 LOC, `parameters.rs` 113 LOC, and portable M2M codec state
in `m2m/mod.rs`) into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
the Linux `ioctl`/`mmap`/`poll` and `sys/videodev2.rs` shell for
[linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md).

Non-goals: rewriting Linux kernel `ioctl`/`mmap`/`poll` calls or
`sys/videodev2.rs` unions (owned by
[linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md));
breaking `kodecs-v4l` public semver.

## Plan

1. **Add `kodecs-v4l` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port V4L2 FourCC/pixel-format, multi-planar stride/sizeimage layout
     validation (`format/mod.rs`, `m2m/format.rs`, `m2m/layout.rs`), M2M
     CAPTURE/OUTPUT queue slot state machine (`m2m/queue.rs`, pure parts of
     `m2m/mod.rs`), capability/control/framesize/parameters parsing into `.rt`.
   - Keep `kodecs-v4l`'s offline mock codec/camera drivers (`v4l2/api/mock/*`)
     and `v4l_driver` fuzz target verifying the `.rt` core under Miri, and
     update `quest.toml` (`rattle`, `rattle-package`, `miri-v4l`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-v4l/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-v4l`,
     `just semver kodecs-v4l`, `just rattle-package kodecs-v4l`, and
     `just v4l2` (where `vivid`/`vicodec` are loaded).

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-v4l`, `just semver kodecs-v4l`, `just rattle-package kodecs-v4l`, and `just v4l2`.

## Related

- [linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md) - Phase 2 rewrite of `ioctl`/`mmap`/`poll` and `videodev2` into Rattle
