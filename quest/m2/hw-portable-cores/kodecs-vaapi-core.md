# [M] Port kodecs-vaapi portable picture/slice packing, AV1 OBU headers, and surface-pool state into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-vaapi` — H.264/H.265 decode
reference-list/picture-param/slice-param packing (`decode.rs`,
`decode/h265.rs`), H.264/H.265/AV1 encode header/param/rate-control packing
and AV1 OBU bitstream generation (`encode.rs`, `encode/h265.rs`,
`encode/av1.rs`), VPP color/scaling parameter logic (`vpp.rs`), and surface/
buffer-slot lifecycle state machines (`surface.rs`, `picture.rs`, `image.rs`) —
into a proven native Rattle core (`#![total]`, `#![never_panics]`,
`specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only the `libva`/`libva-drm`
`dlopen` FFI shell and `bindings/libva.rs` for
[linux-vaapi-driver](/quest/m3/hw-rattle-drivers/linux-vaapi-driver.md).

Non-goals: rewriting `bindings/libva.rs` (16.6k LOC) or `libva` `dlopen` FFI
calls (owned by
[linux-vaapi-driver](/quest/m3/hw-rattle-drivers/linux-vaapi-driver.md));
breaking `kodecs-vaapi` public semver; or degrading VA-API GPU round-trip
correctness.

## Plan

1. **Add `kodecs-vaapi` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port H.264 and H.265 DPB-to-VAAPI picture/slice/IQ-matrix parameter
     packing (`decode.rs`, `decode/h265.rs`) into `.rt`, proving index bounds
     and reference-slot invariants statically.
   - Port H.264, H.265, and AV1 encode config/sequence/picture/slice parameter
     generation and AV1 OBU header writing (`encode.rs`, `encode/h265.rs`,
     `encode/av1.rs`), plus VPP color/rect validation (`vpp.rs`) and surface-slot
     allocation tracking into `.rt`.
   - Update `quest.toml` (`rattle`, `rattle-package`, `miri-vaapi`).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-vaapi/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-vaapi`,
     `just semver kodecs-vaapi`, `just rattle-package kodecs-vaapi`, and
     `just vaapi` on Intel/AMD hardware where available.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-vaapi`, `just semver kodecs-vaapi`, `just rattle-package kodecs-vaapi`, and `just vaapi`.

## Required

- [h264-library-entry](/quest/m1/h264-library-entry.md) - provides `kodecs-h264/src/lib.rt` needed by H.264 DPB/syntax packing in `.rt`
- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - removes duplicated level tables from `kodecs-vaapi/src/encode*.rs` first

## Related

- [cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers](/quest/m1/cut-miri-vaapi-cpu-and-fix-ffi-miri-triggers.md) - `m1` Miri trigger and CPU budget fix
- [linux-vaapi-driver](/quest/m3/hw-rattle-drivers/linux-vaapi-driver.md) - Phase 2 rewrite of `libva` FFI and `bindings/libva.rs` into Rattle
