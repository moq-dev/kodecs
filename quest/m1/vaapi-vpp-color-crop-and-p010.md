# [S] Fix kodecs-vaapi VPP RGB range, chroma siting, untagged P010 refusal, and visible crop

## Goal

Eliminate three silent pixel-fidelity defects in `kodecs-vaapi`'s VPP and DMA-BUF paths — silent SDR misclassification of untagged 10-bit `P010` (`color: None`) DMA-BUFs in `encode_dmabuf` / `Processor::convert`, unspecified RGB range/matrix and chroma siting on Mesa/Gallium `Colors::Explicit` VPP blits, and coded macroblock-padding rows being scaled into VPP output when visible crop differs from coded surface size — all strictly non-breaking with zero breaking public API changes.

Non-goals: refusing explicitly SDR-tagged 10-bit `P010` (`color: Some(Color::BT601 | Color::BT709)`), adding 10-bit Main10 encoding or BT.2020/PQ/HLG tone-mapping, or removing the existing `DmaBuf::from_prime` signature before [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md).

## Plan

Decided 2026-12-25 (maintainer-delegated, `/quest-plan` silent media-quality audit; revised after Round 1 review):

- ✅ Fix all three VPP/DMA-BUF pixel-fidelity bugs non-breakingly in `m1` now: refuse `VA_FOURCC_P010` only when its `color` is `None` (keeping explicitly SDR-tagged `Some(Color::BT601 | Color::BT709)` 10-bit `P010` -> 8-bit `NV12` downconversion working), fix `Colors::Explicit` RGB full-range/identity + 4:2:0 left-cosited chroma siting, and plumb `surface_region` + additive `DmaBuf::from_prime_cropped` (rejected: refusing all `P010` including SDR-tagged buffers, which would break valid 10-bit SDR depth reduction in a non-breaking release; breaking `DmaBuf::from_prime` ahead of `moq-dev/moq#13809`).

Culprit: `356ddeab` (vendored from `moq-dev/vaapi`), `kodecs-vaapi/src/vpp.rs` (`Colors::Explicit`), and `kodecs-vaapi/src/dmabuf.rs` (`65d0471d`, [moq-dev/kodecs#306](https://github.com/moq-dev/kodecs/pull/306)).

Changes:

1. **Refuse untagged 10-bit `P010` (`color: None`) while keeping SDR-tagged `P010` working (`kodecs-vaapi/src/encode.rs:552-586`, `kodecs-vaapi/src/vpp.rs:208-227`)**:
   - `kodecs-vaapi::Color` only models 8-bit SDR `Bt601`/`Bt709` (`color.rs:14-31`) and `Encoder` only encodes 8-bit `NV12`. While a 10-bit `P010` buffer explicitly tagged `Some(Color::BT709)` or `Some(Color::BT601)` is a valid 10-bit SDR depth reduction, an untagged `P010` buffer (`color: None`, such as an HDR BT.2020/PQ/HLG capture or `DmaBuf::from_prime` export) currently hits `buffer.color.unwrap_or(self.config.color)` in `encode_dmabuf` (`:573`) and is silently converted as BT.709 SDR.
   - Reject `VA_FOURCC_P010` with `Error::Refused` in `encode_dmabuf` when `buffer.color.is_none()` (and in `Processor::convert` / `resize` when `input` is `P010` and `input_color.is_none()`), requiring callers to name an explicit SDR `Color` for 10-bit `P010` inputs while leaving explicitly tagged SDR `P010`, `drm::P010`, and `DmaBuf::fourcc()` working.
2. **Explicit RGB full range, identity matrix, and 4:2:0 chroma siting in VPP (`kodecs-vaapi/src/vpp.rs:367-399`, `kodecs-vaapi/src/buffer/proc_pipeline.rs:14-34`)**:
   - In `vpp.rs:374-379` (`Colors::Explicit`, used on Mesa/Gallium drivers including AMD `radeonsi`), `encode_dmabuf` passes `input_color = None` for packed RGB DMA-BUFs, which currently constructs `VAProcColorStandardExplicit` with `color_range = 0` (`VA_SOURCE_RANGE_UNKNOWN`) and `matrix_coefficients = MATRIX_UNSPECIFIED (2)`.
   - Pass explicit input-is-RGB intent (rather than conflating RGB with untagged YUV via `input_color == None`) into `pipeline(...)`: for RGB inputs under `Colors::Explicit`, set `color_range = VA_SOURCE_RANGE_FULL` and `matrix_coefficients = 0` (identity/RGB), while keeping untagged YUV-to-YUV blits untouched.
   - Set explicit 4:2:0 MPEG-2 left-cosited chroma siting (`VA_CHROMA_SITING_HORIZONTAL_LEFT | VA_CHROMA_SITING_VERTICAL_CENTER`) on YUV `ProcColorProperties` (matching H.264/H.265/AV1 VUI defaults) instead of `0` (`VA_CHROMA_SITING_UNKNOWN`).
3. **Preserve visible crop rect in VPP (`kodecs-vaapi/src/buffer/proc_pipeline.rs:48-65`, `kodecs-vaapi/src/vpp.rs:208-275`, `kodecs-vaapi/src/dmabuf.rs:150-175`)**:
   - Hold an optional owned `Box<bindings::VARectangle>` inside `ProcPipelineParameterBuffer` so `surface_region` points to a valid `VARectangle { x: 0, y: 0, width, height }` for the lifetime of `vaRenderPicture` whenever a surface's visible dimensions differ from its coded dimensions (preventing e.g. `1920x1088` macroblock padding rows from being scaled into a `1920x1080` VPP output).
   - Add an additive `DmaBuf::from_prime_cropped(exported: DrmPrimeSurfaceDescriptor, width: u32, height: u32) -> anyhow::Result<Self>` (validating `1 <= width <= exported.width` and `1 <= height <= exported.height`), and clarify in `DmaBuf::from_prime`'s doc comment that `DrmPrimeSurfaceDescriptor` carries coded surface dimensions (use `from_prime_cropped` when visible dimensions differ from coded dimensions).
4. **Verification**:
   - Add offline unit/mock tests checking: `encode_dmabuf` rejects untagged `drm::P010` (`color: None`) with `Error::Refused` while still accepting `drm::P010` with `color: Some(Color::BT709)`; `pipeline(..., Colors::Explicit, ...)` sets `VA_SOURCE_RANGE_FULL`, identity matrix `0`, and left-cosited 4:2:0 chroma siting for RGB->NV12 blits without altering YUV->YUV untagged blits; `DmaBuf::from_prime_cropped` validates bounds and `ProcPipelineParameterBuffer` sets `surface_region` safely (including under `just miri` so the owned `VARectangle` pointer lifetime is Miri-verified).
   - Run `nix develop --command just ci` and `just miri` on Linux; run `just vaapi` on Intel `iHD` and AMD `radeonsi` when hardware is available (verifying RGB `(0,0,0)`/`(255,255,255)` -> limited `Y=16`/`235` within ±1 and zero sentinel bleed from rows `1080..1088` on a `1920x1088`->`1920x1080` resize; note any hardware gap in the PR).

## Hosts

- linux - `kodecs-vaapi` and Miri run on Linux

## Related

- [Make kodecs-vaapi encode and decode async rings with pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - must preserve untagged `P010` refusal, explicit RGB/chroma VPP properties, and `surface_region` crop (and can drop/simplify uncropped `DmaBuf::from_prime` in its breaking bump)
- [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809) - downstream `moq-video` VA-API adoption
