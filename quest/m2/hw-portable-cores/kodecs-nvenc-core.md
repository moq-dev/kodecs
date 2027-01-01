# [M] Port kodecs-nvenc portable encode config, session, decode state, and GUID/result logic into Rattle

## Goal

Move all pure portable Rust logic in `kodecs-nvenc` (`decode/state.rs` 492 LOC
DPB/surface state, `encode/config.rs` 505 LOC bitrate/profile/VUI validation,
`encode/session.rs` 381 LOC slot/ring/reconfigure state, `result.rs` 228 LOC
NVENC/CUVID error mapping, and `sys/guid.rs` 234 LOC GUID/version constants)
into a proven native Rattle core (`#![total]`, `#![never_panics]`,
`specs/Allows.antt`, zero `unsafe` in `.rt`), leaving only the `cudarc` /
`libcuda` / `libnvcuvid` / `libnvidia-encode` FFI shell and `sys/linux_sys/*`
for [linux-nvenc-driver](/quest/m3/hw-rattle-drivers/linux-nvenc-driver.md).

Non-goals: rewriting `sys/linux_sys/{nvEncodeAPI,cuviddec,nvcuvid}.rs` (22.7k
LOC) or `cudarc`/`libloading` FFI calls (owned by
[linux-nvenc-driver](/quest/m3/hw-rattle-drivers/linux-nvenc-driver.md));
adding Ada+ AV1 encode (owned by
[nvenc-av1-encode](/quest/m3/nvenc-av1-encode.md)); or porting Rust `klaw`
models (owned by
[in-crate-tests-models-and-benches](/quest/m3/rattle-harnesses-and-fuzz/in-crate-tests-models-and-benches.md)).

## Plan

1. **Add `kodecs-nvenc` Rattle core (`snek.toml`, `src/*.rt`, `specs/Allows.antt`, `build.rs`)**:
   - Port `decode/state.rs` (surface slot pool, parser/display/reorder state,
     loss/flush transitions), `encode/config.rs` (preset/profile/bitrate/VUI/
     IDR-period validation), `encode/session.rs` (in-flight input/output slot
     lifecycle and dynamic bitrate reconfigure state), `result.rs`, and
     `sys/guid.rs` into `.rt`.
   - Keep `kodecs-nvenc`'s `klaw` history models and mock drivers verifying the
     new `.rt` core end-to-end, remove `kodecs-nvenc` from `[tests.rattle-package] exclude_units`
     in `quest.toml`, and update `quest.toml` (`rattle`, `miri-nvenc`) and
     `just/gate.just` (two-width Miri).
2. **Verify**:
   - Run `just rattle-prove` on Linux and commit `kodecs-nvenc/mir/` records.
   - Run `nix develop --command just ci`, `just miri kodecs-nvenc`,
     `just semver kodecs-nvenc`, `just rattle-package kodecs-nvenc`, and
     `just nvidia` on an NVIDIA GPU host where available.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-nvenc`, `just semver kodecs-nvenc`, `just rattle-package kodecs-nvenc`, and `just nvidia`.

## Related

- [nvenc-av1-encode](/quest/m3/nvenc-av1-encode.md) - `m3` Ada+ AV1 encode expansion on top of this core
- [linux-nvenc-driver](/quest/m3/hw-rattle-drivers/linux-nvenc-driver.md) - Phase 2 rewrite of `cudarc`/NVENC/NVDEC FFI into Rattle
