# [M] Add Ada+ AV1 hardware encoding to kodecs-nvenc

## Goal

Add `encode::Codec::Av1` to `kodecs-nvenc` using the NVENC API 12.1+ AV1
bindings already generated in `kodecs-nvenc/src/sys/`
(`NV_ENC_CODEC_AV1_GUID`, `NV_ENC_AV1_PROFILE_MAIN_GUID`, `NV_ENC_CONFIG_AV1`,
`NV_ENC_PIC_PARAMS_AV1`), emitting OBU bitstreams with a sequence header OBU on
every keyframe (for live late-joiners), failing cleanly with a typed error on
pre-Ada GPUs that lack AV1 encode, and adding offline mock, `klaw` model,
Miri, fuzz, and Ada GPU `just nvidia` round-trip tests—unblocking
[moq-dev/moq#12147](https://github.com/moq-dev/moq/issues/12147).

Non-goals: adding 10-bit / 4:4:4 AV1 encoding (stay within 8-bit 4:2:0 Main
profile); adding B-frame / offline lookahead modes (`VISION.md` real-time-only
guardrail); adding a software AV1 decoder to `kodecs`; or implementing VA-API
AV1 encode (`kodecs-vaapi` already encodes AV1).

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Plan `kodecs-nvenc` AV1 encode in `m3` to close the hardware AV1 encode
  gap needed by `moq-dev/moq#12147` (`kodecs-nvenc` already decodes AV1 and
  already carries the `NV_ENC_CONFIG_AV1` / `NV_ENC_CODEC_AV1_GUID` sys
  bindings in `kodecs-nvenc/src/sys/guid.rs:32,144` and
  `kodecs-nvenc/src/sys/linux_sys/nvEncodeAPI.rs:34-48,728-755`).

1. **Extend `kodecs-nvenc::encode::Config` and driver setup for `Codec::Av1`**:
   - Add `Codec::Av1` to `#[non_exhaustive] pub enum Codec` (in `kodecs-nvenc`'s
     native `.rt` config/session core ported by
     [kodecs-nvenc-core](/quest/m2/hw-portable-cores/kodecs-nvenc-core.md),
     mapping `guid()` to `NV_ENC_CODEC_AV1_GUID` and `profile()` to
     `NV_ENC_AV1_PROFILE_MAIN_GUID`).
   - Populate `NV_ENC_CONFIG_AV1` using the vendored NVENC 12.1 bindings
     (zero-delay live settings: 8-bit 4:2:0 with
     `set_inputPixelBitDepthMinus8(0)` and `set_pixelBitDepthMinus8(0)`,
     `repeatSeqHdr = 1` so every keyframe carries the sequence header OBU,
     `idrPeriod`, `chromaFormatIDC = 1`, and tile/color VUI mapping matching
     H.264/H.265) and `NV_ENC_PIC_PARAMS_AV1`, forcing keyframes via
     `NV_ENC_PIC_FLAGS::NV_ENC_PIC_FLAG_FORCEIDR` in `encodePicFlags` (matching
     `kodecs-nvenc/src/encode.rs:291` for H.264 and H.265 — never
     `forceIntraRefreshWithFrameCnt`, which starts gradual intra refresh).
   - Query `NvEncGetEncodeGUIDs` / `NvEncGetEncodeProfileGUIDs` at session
     open and return a clear typed unsupported error on pre-Ada GPUs (Ampere,
     Turing, etc.) without leaking slots or surfaces.
   - Support dynamic `set_bitrate` and forced keyframes on AV1 sessions,
     matching H.264 and H.265 semantics.
2. **Add offline mock, Miri, fuzz, and hardware tests**:
   - Extend `kodecs-nvenc/src/encode/mock.rs`, `model.rs`, `fuzz.rs`, and
     `test.rs` to cover `Codec::Av1` capability probing (supported vs pre-Ada
     rejection), keyframe sequence-header flags, dynamic reconfigure, and
     error-path cleanup under `just miri kodecs-nvenc`.
   - Add an AV1 encode -> NVDEC AV1 decode GPU round-trip test under
     `just nvidia` (failing loudly if an Ada+ GPU is required/selected vs
     verifying clean `Unsupported` refusal on pre-Ada GPUs; document tested GPU
     generation in PR `## Validation` and `kodecs-nvenc/README.md`).
3. **Verify**:
   - Run `nix develop --command just ci`, `just miri kodecs-nvenc`,
     `just semver kodecs-nvenc`, and `just nvidia` on an NVIDIA GPU host.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-nvenc`, `just semver kodecs-nvenc`, `just rattle-package kodecs-nvenc`, and `just nvidia` (Ada+ GPU for AV1 encode round-trip; pre-Ada GPU for clean refusal check).

## Required

- [kodecs-nvenc-core](/quest/m2/hw-portable-cores/kodecs-nvenc-core.md) - moves `encode/config.rs` and `encode/session.rs` into `.rt` before AV1 extends them

## Related

- [moq-dev/moq#12147](https://github.com/moq-dev/moq/issues/12147) - downstream consumer request for NVENC Ada+ AV1 encode
