# [M] Port kodecs-vkvideo portable codec params, color, config, and session scheduling into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-vkvideo` (`codec.rs` 1,116 LOC
H.264/H.265 Vulkan Video SPS/PPS/VPS/slice-header parameter builders,
`config.rs` 171 LOC, `color.rs` 122 LOC, `input.rs` 95 LOC, and portable
DPB-slot/session/resource state tracking in `session.rs` and `encoder.rs`) into
a proven native Rattle core (`#![total]`, `#![never_panics]`,
`specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only the Vulkan loader /
command-buffer FFI shell (`device.rs`, `resources.rs`, `import.rs`,
`convert.rs`) for [vkvideo-driver](/quest/m3/hw-rattle-drivers/vkvideo-driver.md).

Non-goals: rewriting `ash` Vulkan loader/command-buffer calls (owned by
[vkvideo-driver](/quest/m3/hw-rattle-drivers/vkvideo-driver.md)); adding
Vulkan Video H.264/H.265 decode (owned by
[vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md)); or
duplicating level tables/builders from `kodecs-h264`/`kodecs-h265`.

## Plan

1. **Add `kodecs-vkvideo` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Depend on `kodecs_h264` and `kodecs_h265` Rattle libraries (`src/lib.rt`)
     for shared level selection and parameter-set builders.
   - Port `codec.rs` (StdVideoH264/StdVideoH265 parameter packing and slice
     header assembly), `config.rs`, `color.rs`, `input.rs`, bitstream
     addressability guards (`isize::MAX`), and DPB slot / rate-control state
     scheduling into `.rt`.
   - Update `quest.toml` (`rattle`, `rattle-package`, `miri-vkvideo`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-vkvideo/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-vkvideo`,
     `just rattle-package kodecs-vkvideo`, and `just vkvideo` on a Vulkan Video
     GPU with validation layers enabled.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-vkvideo`, `just rattle-package kodecs-vkvideo`, and `just vkvideo`.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` so `kodecs-vkvideo`'s `.rt` core can import `kodecs_h264` directly
- [vkvideo-alignment-and-h265-gate](/quest/m1/vkvideo-alignment-and-h265-gate.md) - lands `m1` alignment and vendor-gate fixes in `kodecs-vkvideo` first
- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - moves level tables and parameter-set builders into `kodecs-h264`/`kodecs-h265` first
- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - settles pre-0.1.0 API conventions first

## Related

- [vkvideo-driver](/quest/m3/hw-rattle-drivers/vkvideo-driver.md) - Phase 2 rewrite of Vulkan FFI shell into Rattle + loader shim
- [vkvideo-h264-h265-decode](/quest/m3/vkvideo-h264-h265-decode.md) - `m3` decode expansion
- [kodecs-vkvideo-trusted-publisher](/quest/m2/kodecs-vkvideo-trusted-publisher.md) - `0.1.0` publish
