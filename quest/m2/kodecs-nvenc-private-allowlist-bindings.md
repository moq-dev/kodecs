# [M] Privatize kodecs-nvenc sys and cuvid bindings and allowlist used symbols

## Goal

Make `kodecs-nvenc`'s `sys` and `cuvid` modules private, allowlist only the ~159 NVIDIA Video Codec SDK symbols the crate actually references (cutting ~7.8k `.rs` LoC of unused bindings plus any remaining unused layout tests, while keeping `#288` ABI layout assertions on every retained used struct), preserve NVIDIA's required MIT copyright/permission notice in a packaged `kodecs-nvenc/LICENSE.nvidia` (matching `kodecs-vaapi/LICENSE.libva`), and delete the 6,136 LoC of checked-in C headers in `src/sys/headers/*.h` by fetching hash-pinned MIT headers on demand in `bindgen.sh` — aligning `kodecs-nvenc` with every other FFI crate in `kodecs` with zero breakage in `moq-dev/moq`.

Non-goals: changing `cuda::Buffer` ownership or `encode::Config`/`decode::Config` shapes (owned by [kodecs-nvenc-api-spike](/quest/m2/kodecs-nvenc-api-spike.md)), fixing NVDEC crop ([moq-dev/kodecs#484](https://github.com/moq-dev/kodecs/issues/484)), or fixing NVDEC/NVENC concurrency ([moq-dev/kodecs#493](https://github.com/moq-dev/kodecs/issues/493)).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` LoC-reduction audit; supersedes `#449`'s public-`sys` escape hatch):

- ✅ Privatize `sys` and `cuvid`, allowlist only the symbols `kodecs-nvenc` uses (keeping ABI layout assertions on the retained used structs), and remove checked-in `src/sys/headers/*.h` in favor of hash-pinned on-demand fetches in `bindgen.sh` (rejected: keeping `src/sys/headers/*.h` checked in; keeping `sys` and `cuvid` public). Downstream audit confirmed `moq-video` references zero items from `kodecs_nvenc::sys` or `kodecs_nvenc::cuvid`.

Changes:

1. **Privatize `sys` and `cuvid`** (`kodecs-nvenc/src/lib.rs:22-28`, `src/cuvid.rs`, `src/sys/mod.rs`):
   - Change `pub mod cuvid;` and `pub mod sys;` to private modules (`mod cuvid; mod sys;`), matching `kodecs-vaapi`, `kodecs-pipewire`, `kodecs-alsa`, and `kodecs-v4l`.
   - Delete dead `pub` re-exports/docs pointing to `sys` and `cuvid`, and trim unused GUID constants in `src/sys/guid.rs` (234 LoC) down to those `encode` actually uses.
2. **Preserve NVIDIA's MIT notice, then remove checked-in headers & allowlist `bindgen.sh`** (`kodecs-nvenc/LICENSE.nvidia`, `kodecs-nvenc/src/sys/linux_sys/bindgen.sh`, `src/sys/headers/`):
   - Copy NVIDIA's MIT copyright and permission notice (`Copyright (c) 2010-2023 NVIDIA Corporation`, identical across `nvEncodeAPI.h`, `cuviddec.h`, and `nvcuvid.h`) into a packaged `kodecs-nvenc/LICENSE.nvidia` (referenced in `kodecs-nvenc/README.md`, matching `kodecs-vaapi/LICENSE.libva`) **before** deleting `src/sys/headers/*.h`, so published crates.io packages of NVIDIA-derived bindings still include the required notice. Update the superseded rejected bullet in `quest/m2/audit-cost.md:68` in the same PR.
   - Delete `kodecs-nvenc/src/sys/headers/{nvEncodeAPI.h,cuviddec.h,nvcuvid.h}` (6,136 LoC).
   - Update `bindgen.sh` to fetch hash-pinned MIT headers on demand (e.g., pinned `FFmpeg/nv-codec-headers` tag or pinned upstream commit matching SDK 12.1, alongside the existing hash-pinned `cuda.h` fetch) into `$tmp`, as `kodecs-vaapi/bindgen.sh` does for `libva`.
   - Replace wildcard allowlists (`NVENC.*`, `NV_ENC.*`, `CU.*`, `cudaVideo.*`, `cudaAudio.*`, `HEVC.*` — 87% unreferenced, pulling MPEG1/2/4, VC1, JPEG, VP8/9, `cudaAudio`, `CUvideosource`, `CUvideodemuxer`, and legacy presets) with explicit symbol allowlists covering only the types, functions, and constants `kodecs-nvenc` actually names.
   - Keep x86_64 Linux ABI layout assertions on the small set of retained used structs (preferring `const _: ()` assertions on modern bindgen as in `kodecs-vaapi`/`kodecs-pipewire`, or keeping `#288` layout checks scoped to the retained types if coordinating with [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553)'s `m1` `nvenc-drop-bindgen-layout-tests.md`).
3. **Update docs & verify**:
   - Update `kodecs-nvenc/README.md`, `MIGRATE.md`, and crate docs (note this is a breaking `!` release).
   - Run `nix develop --command just ci`, `just miri`, and `just nvidia` on an NVIDIA GPU host (or note any host GPU gap in the PR); confirm `x86_64-pc-windows-gnu` / non-Linux stub builds still compile cleanly.

## Hosts

- linux - regenerate Linux bindings and run `just miri` / `just nvidia`

## Related

- [Spike: Tighten kodecs-nvenc configs and consume cuda::Buffer on Ended](/quest/m2/kodecs-nvenc-api-spike.md) - complementary public API spike (can land in either order or share a breaking release)
- [moq-dev/kodecs#553](https://github.com/moq-dev/kodecs/pull/553) - plans `m1` removal of the 104 runtime `bindgen_test_layout_*` functions in `kodecs-nvenc`
