# [S] Fix kodecs-nvenc VBR targetQualityLSB bleed, encode capability probes, and retired-decoder drop safety

## Goal

Close verified hardware-driver parity and safety gaps in `kodecs-nvenc`: clear
preset `targetQualityLSB` bleed in `Rate::Quality`, probe missing encode
capabilities (`MB_NUM_MAX`, rate-control modes, dynamic bitrate change, and
profile support) up front, and enforce `Hardware::retired` directly inside
`Hardware::drop`.

Non-goals: changing `kodecs-nvenc`'s async ring or pinned CUDA staging API
(owned by [nvenc.md](/quest/m2/hw-async-pipeline/nvenc.md) / PR #639), adding
AV1 encode or 10-bit Main10 support, or changing platform target gates (owned
by [nvenc-linux-target-gate.md](/quest/m1/nvenc-linux-target-gate.md)).

## Plan

Verified defects on `origin/main`:

1. **VBR `Rate::Quality` leaves preset `targetQualityLSB` untouched**
   (`kodecs-nvenc/src/encode/config.rs:175-195`;
   `kodecs-nvenc/src/encode/config/test.rs:17-29`):
   - `Rate::Quality::apply` sets `rc.rateControlMode = NV_ENC_PARAMS_RC_VBR`,
     `rc.averageBitRate = 0`, `rc.maxBitRate = bitrate`, and
     `rc.targetQuality = level`, but leaves `rc.targetQualityLSB` (the
     fractional 8.8 quality part, `nvEncodeAPI.h:1514`) at whatever
     `NvEncGetEncodePresetConfigEx` populated.
   - `encode/config/test.rs:17-29` starts from zeroed `NV_ENC_CONFIG::default()`,
     so preset `targetQualityLSB` bleed is untested.
   - Fix: set `rc.targetQualityLSB = 0` in `Rate::Quality::apply`, and extend
     `encode/config/test.rs` to pre-populate a non-zero `targetQualityLSB`
     before calling `config.apply`.

2. **Missing NVENC encode capability probes**
   (`kodecs-nvenc/src/encode.rs:265-285, 412-447`;
   `kodecs-nvenc/src/encode/api.rs`; `kodecs-nvenc/src/encode/session.rs`):
   - `check_size` only queries `WIDTH_MIN`, `HEIGHT_MIN`, `WIDTH_MAX`, and
     `HEIGHT_MAX`. It does not check:
     - `NV_ENC_CAPS_MB_NUM_MAX` (mirroring `decode/caps.rs:53`'s `nMaxMBCount`
       check — a wide×tall picture within independent width/height ceilings can
       exceed the GPU's macroblock budget),
     - `NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES` (verify the GPU supports CBR
       or VBR before `NvEncInitializeEncoder` fails with opaque `Error::Call`),
     - `NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE` (query at open and return
       `Error::Unsupported` from `set_bitrate` when the GPU reports 0 instead of
       failing with an opaque `NvEncReconfigureEncoder` error), and
     - profile support via `nvEncGetEncodeProfileGUIDCount` +
       `nvEncGetEncodeProfileGUIDs` so an unsupported profile fails as
       `Error::Unsupported` rather than `NvEncInitializeEncoder: InvalidParam`.
   - Fix: probe `NV_ENC_CAPS_MB_NUM_MAX` (comparing
     `size.width.div_ceil(16) * size.height.div_ceil(16)` when the driver
     reports a positive cap), `NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES`
     (confirming the driver's exact bitmask convention against `just nvidia`
     on hardware — `nvEncodeAPI.h:825` documents a bitmask of
     `NV_ENC_PARAMS_RC_MODE` values — and skipping refusal if the driver returns
     `0` / unsupported), `NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE`, and profile
     GUIDs (when the optional profile-enumeration entrypoints are present in
     `NV_ENCODE_API_FUNCTION_LIST`), mapping missing capabilities to
     `Error::Unsupported`.

3. **Self-enforcing `Hardware::drop` retirement guard**
   (`kodecs-nvenc/src/decode/hardware.rs:111-118`):
   - `Hardware` documents that once `retired` is set after a failed stream
     synchronization, a surface may still be mapped and the decoder must never
     be destroyed — yet `Hardware::drop` calls `(self.api.destroy_decoder)(self.raw)`
     unconditionally, relying entirely on `State::release` calling `mem::forget`.
   - Fix: short-circuit `if self.retired { return; }` at the top of
     `Hardware::drop` so a retired decoder can never invoke
     `cuvidDestroyDecoder` even on unwind or future call-site changes.

4. **Tests & verification**:
   - Extend `kodecs-nvenc/src/encode/mock.rs`, `encode/test.rs`,
     `encode/config/test.rs`, and `decode/test.rs` to cover every probe refusal,
     `targetQualityLSB` clearing, and retired `Hardware::drop`.
   - Run `nix develop --command just ci` (including `miri-nvenc`) and run
     `just nvidia` on an NVIDIA GPU host when available (otherwise note the
     hardware verification gap in the PR).

## Hosts

- linux - `just ci` and `miri-nvenc` run on Linux

## Related

- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - active PR #639 edits `encode.rs` and `decode/hardware.rs`; coordinate cleanly against it
- [Gate kodecs-nvenc to Linux-only matching sibling FFI crates](/quest/m1/nvenc-linux-target-gate.md) - sibling `kodecs-nvenc` cross-platform quest
