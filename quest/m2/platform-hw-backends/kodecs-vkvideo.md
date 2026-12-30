# [M] Create kodecs-vkvideo for cross-vendor Vulkan Video H.264/H.265 encoding

## Goal

Create a MoQ-independent `kodecs-vkvideo` workspace crate providing
runtime-loaded (`ash::Entry::load()`, zero C headers) cross-vendor Vulkan Video
(`VK_KHR_video_encode_{h264,h265}`) hardware encoding over proven `kodecs-h264`
and `kodecs-h265` parameter-set/header writers and `Dpb<H>`, extracting and
generalizing `moq-dev/moq`'s RADV Vulkan Video encoder while replacing its
hand-rolled codec header/DPB state with `kodecs`'s proven Rattle cores.

Non-goals: Vulkan Video stateless *decoding* in this first PR (follow-up quest
once the `kodecs-vkvideo` foundation and GPU tests prove out); retiring
`kodecs-vaapi` or `kodecs-nvenc`; migrating `moq-video` in `moq-dev/moq`
(separate downstream PR after crates.io release).

## Plan

Decided 2026-12-29 (`/quest-plan` long-term direction pass, superseding closed
[#656](https://github.com/moq-dev/kodecs/issues/656)) and refined 2026-12-30
(maintainer, `/quest-plan` 24h audit):

- ✅ Build `kodecs-vkvideo` starting with runtime-loaded H.264 and H.265
  encoding over the now-landed `kodecs-h264` and `kodecs-h265` proven Rattle
  syntax/header-writer/DPB primitives, extracting the battle-tested RADV
  pipeline from `moq-dev/moq`'s `rs/moq-video/src/encode/backend/vulkan/` and
  leaving stateless Vulkan Video decode for a dedicated follow-up quest
  (rejected: leaving Vulkan Video encode trapped inside `moq-video` duplicating
  `StdVideoH264`/`StdVideoH265` parameter-set math; combining encode and
  stateless decode into one `[L]` PR).
- ✅ Gate `kodecs-vkvideo` behind finishing the `kodecs-h264` native Rattle
  port (including Verus retirement) and
  [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) so agents
  converge on finishing core codec infrastructure before opening a 4th new
  hardware backend crate (rejected: keeping `kodecs-vkvideo` unblocked right
  now; dropping `kodecs-vkvideo` completely).

1. **Build the pure `StdVideo` mapping and DPB/rate-control core**:
   - Define typed, misuse-proof `Codec` (`H264`, `H265`), `Config`
     (`NonZeroU32` dimensions/framerate, profile, color metadata, rate control),
     `Applied`, `EncodedFrame`, and `Error` (no `anyhow`).
   - Replace `moq-video/src/encode/backend/vulkan/codec.rs`'s hand-rolled
     H.264/H.265 parameter-set/POC/DPB management with `kodecs-h264` and
     `kodecs-h265` syntax/DPB primitives, translating validated structs into
     `ash::vk::native::StdVideoH264*` / `StdVideoH265*` descriptors with
     exhaustive offline unit tests (run unconditionally on Linux CI without a
     GPU!).
2. **Implement runtime-loaded Vulkan Video encoder (`ash::Entry::load()`)**:
   - Reference `moq-dev/moq`'s `rs/moq-video/src/encode/backend/vulkan/`
     (`device.rs`, `session.rs`, `resources.rs`, `import.rs`, `convert.rs`,
     `nv12.wgsl`/`nv12.spv`) for queue discovery, video session + parameter set
     lifecycle, command buffer/fence/ring management, external RGBA/BGRA
     surface import + compute NV12 conversion, and CPU NV12 upload support.
   - Support device selection and clean `Error::Unsupported` when no Vulkan
     loader or `VK_KHR_video_encode_{h264,h265}` queue family exists, with
     clean fence drain before GPU resource teardown on `Drop`.
3. **Wire workspace and verification**:
   - Add `kodecs-vkvideo` to workspace `Cargo.toml`, add a `[[package]]` entry
     with `release = false` in `.release-plz.toml`, and update `README.md` and
     `llms.txt`.
   - Add `#[ignore = "requires Vulkan Video GPU"]` H.264 and H.265 encode tests
     that decode the produced streams through `kodecs-h264::Decoder` and
     `kodecs-h265::Parser` and fail loudly when no Vulkan Video GPU is present.
   - Verify `nix develop --command just ci` and `cargo package --locked` on
     Linux (and run the ignored GPU tests if a Vulkan Video GPU is available on
     the host; otherwise record the hardware test gap in the PR per
     `AGENTS.md`).

## Hosts

- linux - run `just ci`, offline `StdVideo`/DPB unit tests, and ignored Vulkan Video GPU tests when hardware is available.

## Required

- [h265-writer-and-mp4-poison-fixes](/quest/m1/h265-writer-and-mp4-poison-fixes.md) - fixes `kodecs-h265` header writer `coded` alignment and `level_idc` validation before `kodecs-vkvideo` builds on it
- [decoder-core](/quest/m2/rattle-port/kodecs-h264/decoder-core.md) - converge on finishing `kodecs-h264`'s Rattle port before opening another HW backend crate
- [encoder](/quest/m2/rattle-port/kodecs-h264/encoder.md) - converge on finishing `kodecs-h264`'s Rattle port before opening another HW backend crate
- [retire-verus](/quest/m2/rattle-port/kodecs-h264/retire-verus.md) - finish retiring Verus before opening another HW backend crate
- [unify-rattle-crate-layout](/quest/m2/unify-rattle-crate-layout.md) - land unified top-level `kodecs-h265/` layout before another crate depends on it

## Related

- [platform-hw-backends](/quest/m2/platform-hw-backends/README.md)
- [#656](https://github.com/moq-dev/kodecs/issues/656) - earlier Vulkan Video spike closed before shared Rattle `Dpb<H>` landed; superseded here
