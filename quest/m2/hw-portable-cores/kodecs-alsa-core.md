# [S] Port kodecs-alsa portable PCM parameter negotiation, frame math, and timestamp logic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-alsa` (PCM format/channel/period/
buffer negotiation and frame-byte arithmetic in `pcm.rs`, timestamp conversion
and library-version selection in `pcm/timestamp.rs` 109 LOC, error mapping in
`error.rs` 110 LOC, and device-name/card parsing in `device_name.rs` 81 LOC
and `card.rs` 73 LOC) into a proven native Rattle core (`#![total]`,
`#![never_panics]`, `specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only
the `libasound.so.2` `dlopen`/`poll` FFI shell (`alsa.rs`, `loader.rs`,
`poll.rs`, `ctl.rs`) for
[linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md).

Non-goals: rewriting `libasound` `dlopen`/`dlsym` or `poll` calls (owned by
[linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md));
breaking `kodecs-alsa` public semver.

## Plan

1. **Add `kodecs-alsa` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port PCM sample-format/interleaved/buffer/period/frame-size arithmetic,
     overflow-checked slice-to-frame conversions, xrun/recovery state logic,
     `pcm/timestamp.rs` monotonic/realtime conversions, `error.rs`, and
     `device_name.rs` parsing into `.rt`.
   - Keep `kodecs-alsa`'s in-memory `mock.rs` driver and `alsa_pcm` fuzz target
     exercising the `.rt` core under Miri, and update `quest.toml` (`rattle`,
     `rattle-package`, `miri-alsa`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-alsa/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-alsa`,
     `just semver kodecs-alsa`, and `just rattle-package kodecs-alsa`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-alsa`, `just semver kodecs-alsa`, and `just rattle-package kodecs-alsa`.

## Related

- [linux-audio-v4l-drivers](/quest/m3/hw-rattle-drivers/linux-audio-v4l-drivers.md) - Phase 2 rewrite of `libasound` FFI and `poll` into Rattle
