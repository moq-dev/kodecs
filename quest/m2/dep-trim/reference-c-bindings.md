# [M] Delete openh264-sys2 and ffmpeg-next from kodecs-h264-reference and trim bindgen

## Goal

Replace `openh264-sys2` in `kodecs-h264-reference` with minimal checked-in `libloading 0.9` bindings for OpenH264 2.7.0, replace `ffmpeg-next`/`ffmpeg-sys-next` by binding `libavcodec`/`libavutil` directly in `kodecs-h264-reference/build.rs`, and trim `bindgen` to `runtime`-only—eliminating 13 unique crates, 4 duplicate RustCrypto major-version families, unused `libavformat` linkage, and a redundant `bindgen`/`libclang` build pass.

Non-goals: changing OpenH264's runtime-loaded `.#reference` build in `flake.nix`, altering conformance/differential/benchmark coverage, or adding OpenH264 headers to `.#reference-build`.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` dependency audit):

- ✅ Delete both `openh264-sys2` (checked-in `libloading 0.9` bindings) and `ffmpeg-next`/`ffmpeg-sys-next` (bind `libavcodec`/`libavutil` in existing `build.rs`), and trim `bindgen` to `default-features = false, features = ["runtime"]` (rejected: deleting `openh264-sys2` only while keeping trimmed `ffmpeg-next`; trimming features only while keeping 4 duplicate RustCrypto families).

Implementation:

1. **Replace `openh264-sys2` (`kodecs-h264-reference/Cargo.toml:25`) with checked-in `libloading 0.9` bindings**:
   - Replace `openh264-sys2` with `libloading = "0.9"` (already shared across the workspace).
   - Check in minimal OpenH264 2.7.0 C FFI struct/enum/vtable definitions and a `libloading::Library` loader (`src/openh264/sys.rs`), scoped to the symbols `src/openh264.rs` and `src/openh264/encoder.rs` call (`WelsGetCodecVersion`, `WelsCreateDecoder`, `WelsDestroyDecoder`, `WelsCreateSVCEncoder`, `WelsDestroySVCEncoder`, `ISVCDecoderVtbl`, `ISVCEncoderVtbl`, `SBufferInfo`, `SDecodingParam`, `SEncParamExt`, `SSourcePicture`, `SFrameBSInfo`, and their option enums/constants).
   - Preserve the existing `WelsGetCodecVersion() == (2, 7, 0)` runtime check and keep `.#reference-build` compile-only without building OpenH264 (per `flake.nix:153-155`). Keep OpenH264's BSD-2-Clause header notice alongside any bindings derived from its headers.
2. **Replace `ffmpeg-next` (`kodecs-h264-reference/Cargo.toml:21`) in `build.rs` and trim `bindgen`**:
   - Set `bindgen = { version = "0.73.2", default-features = false, features = ["runtime"] }` (`kodecs-h264-reference/Cargo.toml:28`, dropping `prettyplease` and host `log`).
   - In `kodecs-h264-reference/build.rs`: probe `libavcodec` and `libavutil` via `pkg-config` (already provided by `pkgs.ffmpeg-headless` in `.#reference-build`), include `<libavcodec/avcodec.h>`, `<libavutil/pixdesc.h>`, `<libavutil/log.h>`, and `<libavutil/error.h>` in the existing `bindgen::Builder` header alongside `x264` and `libvmaf`, and allowlist the `av_*`/`avcodec_*`/`AV*`/`FF_COMPLIANCE_STRICT`/`AVERROR_*` items `src/ffmpeg.rs` and `src/h265.rs` use.
   - Migrate `kodecs-h264-reference/src/ffmpeg.rs` (~107 LoC) and `kodecs-h264-reference/src/h265.rs` (which already calls raw `ffi::*` for everything except `codec::Context::new()`) onto `crate::sys`, with small RAII `Drop` guards for `AVCodecContext`, `AVPacket`, and `AVFrame` so error/drop paths never leak.
3. **Verification**:
   - Run `nix develop --command just clippy-reference`, `nix develop --command just reference` (conformance, clips, `h265_differential` regressions, OpenH264/FFmpeg/x264 tests), and `nix develop --command just ci`.
   - Confirm `cargo tree -d` drops `digest 0.10`, `block-buffer 0.10`, `crypto-common 0.1`, `cpufeatures 0.2`, `sha2 0.10`, `generic-array`, `ffmpeg-next`, `ffmpeg-sys-next`, `num_cpus`, `vcpkg`, `hermit-abi`, and `prettyplease`.

## Hosts

- linux - `kodecs-h264-reference` requires Linux Nix shells (`.#reference-build` and `.#reference`)

## Related

- [Speed up Nightly Windows and Reference decoders jobs 3x](/quest/m1/nightly-windows-and-reference-speed.md) - sibling Nightly Reference decoders speedup
