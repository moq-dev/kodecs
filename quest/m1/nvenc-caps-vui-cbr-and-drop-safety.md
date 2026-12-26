# [M] Fix kodecs-nvenc CBR maxBitRate leak, H.265 VUI restriction, capability probes, and retired-decoder drop safety

## Goal

Close verified hardware-driver parity and safety gaps in `kodecs-nvenc`: clear
preset rate-control bleed in CBR mode, signal low-latency VUI bitstream
restrictions on H.265 streams to match H.264 and `kodecs-vaapi`, probe missing
encode capabilities (`MB_NUM_MAX`, rate-control modes, dynamic bitrate change,
and profile support) up front, isolate the `decode::caps` cache key from mock
and multi-driver pollution, and enforce `Hardware::retired` directly inside
`Hardware::drop`.

Non-goals: changing `kodecs-nvenc`'s async ring or pinned CUDA staging API
(owned by [nvenc.md](/quest/m2/hw-async-pipeline/nvenc.md) / PR #639), adding
AV1 encode or 10-bit Main10 support, or changing platform target gates (owned
by [nvenc-platform-gates-and-windows-abi.md](/quest/m1/nvenc-platform-gates-and-windows-abi.md)).

## Plan

Verified defects on `origin/main`:

1. **CBR `Rate::Constant` leaks preset `maxBitRate` and `targetQuality`**
   (`kodecs-nvenc/src/encode/config.rs:180-194`;
   `kodecs-nvenc/src/encode/config/test.rs:17-29`):
   - `Rate::apply` for `Rate::Constant { bitrate, buffer }` sets
     `rc.rateControlMode = NV_ENC_PARAMS_RC_CBR` and `rc.averageBitRate = bitrate`,
     leaving `rc.maxBitRate` and `rc.targetQuality` at whatever
     `NvEncGetEncodePresetConfigEx` populated.
   - `encode/config/test.rs:17-29` starts from zeroed `NV_ENC_CONFIG::default()`,
     so preset `maxBitRate` / `targetQuality` bleed is untested.
   - Fix: set `rc.maxBitRate = bitrate` (per NVIDIA NVENC Programming Guide for
     CBR) and `rc.targetQuality = 0` in `Rate::Constant::apply`, and extend
     `encode/config/test.rs` to pre-populate non-zero `maxBitRate` and
     `targetQuality` before calling `config.apply`.

2. **H.265 VUI omits `bitstreamRestrictionFlag = 1`**
   (`kodecs-nvenc/src/encode/config.rs:407-423`):
   - For H.264 (`encode/config.rs:412`), `Config::apply` sets
     `h264.h264VUIParameters.bitstreamRestrictionFlag = 1` so decoders know
     pictures leave in decode order and do not buffer most of a GOP.
   - For H.265 (`encode/config.rs:416-423`), `NV_ENC_CONFIG_HEVC_VUI_PARAMETERS`
     is identical to `NV_ENC_CONFIG_H264_VUI_PARAMETERS` (`nvEncodeAPI.rs:28`),
     yet `hevc.hevcVUIParameters.bitstreamRestrictionFlag` is left at `0`
     (diverging from both NVENC H.264 and `kodecs-vaapi/src/encode/h265.rs:562`).
   - Fix: set `hevc.hevcVUIParameters.bitstreamRestrictionFlag = 1` and assert
     it in `every_session_returns_each_picture_and_repeats_headers`
     (`encode/config/test.rs:50-54`).

3. **Missing NVENC encode capability probes**
   (`kodecs-nvenc/src/encode.rs:274-295, 412-447`;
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
     reports a positive cap), `NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES`,
     `NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE`, and profile GUIDs (when optional
     profile-enumeration entrypoints are present in the function table), mapping
     missing capabilities to `Error::Unsupported`.

4. **Self-enforcing `Hardware::drop` retirement guard**
   (`kodecs-nvenc/src/decode/hardware.rs:111-118`):
   - `Hardware` documents that once `retired` is set after a failed stream
     synchronization, a surface may still be mapped and the decoder must never
     be destroyed — yet `Hardware::drop` calls `(self.api.destroy_decoder)(self.raw)`
     unconditionally, relying entirely on `State::release` calling `mem::forget`.
   - Fix: short-circuit `if self.retired { return; }` at the top of
     `Hardware::drop` so a retired decoder can never invoke
     `cuvidDestroyDecoder` even on unwind or future call-site changes.

5. **Isolate `decode::caps` cache key from mock and multi-driver collisions**
   (`kodecs-nvenc/src/decode/caps.rs:78-95`):
   - `caps::query` caches `CUVIDDECODECAPS` in a process-global `static CAPS`
     keyed only by `(device.ordinal(), codec.raw())`, ignoring the `cuvid::Api`
     instance (allowing mock tests sharing an ordinal to observe stale caps) and
     omitting chroma/bit-depth from the key.
   - Fix: key cached entries by `(ptr::from_ref(api) as usize, ordinal, codec.raw(), chroma, bit_depth_minus8)`
     (or skip the static cache when `api` is not the singleton `cuvid::Api::get()`
     table) and add a mock regression test verifying two mocks at the same
     ordinal return distinct capabilities.

6. **Tests & verification**:
   - Extend `kodecs-nvenc/src/encode/mock.rs`, `encode/test.rs`,
     `encode/config/test.rs`, and `decode/test.rs` to cover every probe refusal,
     CBR preset bleed, H.265 VUI restriction flag, retired `Hardware::drop`, and
     per-driver `caps::query` isolation.
   - Run `nix develop --command just ci` (including `miri-nvenc`) and run
     `just nvidia` on an NVIDIA GPU host when available (otherwise note the
     hardware verification gap in the PR).

## Hosts

- linux - `just ci` and `miri-nvenc` run on Linux

## Related

- [Make kodecs-nvenc encode and decode async rings with pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - active PR #639 edits `encode.rs` and `decode/hardware.rs`; coordinate or rebase cleanly against it
- [Gate kodecs-nvenc off wasm32/macOS and settle Windows x86_64 NVENC/NVDEC ABI](/quest/m1/nvenc-platform-gates-and-windows-abi.md) - sibling `kodecs-nvenc` cross-platform quest
