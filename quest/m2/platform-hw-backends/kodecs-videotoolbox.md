# [M] Create kodecs-videotoolbox for macOS and iOS H.264/H.265 hardware video

## Goal

Create a MoQ-independent `kodecs-videotoolbox` workspace crate providing typed,
misuse-proof H.264 and H.265 hardware decoding and encoding on macOS and iOS
directly over `objc2-video-toolbox`, `objc2-core-media`, and `objc2-core-video`
(zero C headers, zero `bindgen`), preserving the hard-won Apple Silicon rate
control, Annex-B <-> AVCC/HVCC framing, hardware-acceleration probing, and
zero-copy `CVPixelBuffer` interop proven in `moq-dev/moq`'s `moq-video`
backend.

Non-goals: wrapping Apple AudioToolbox (`kodecs-opus` and `kodecs-aac` cover
audio); AVFoundation / ScreenCaptureKit capture; migrating `moq-video` in
`moq-dev/moq` (separate downstream PR after crates.io release).

## Plan

1. **Design typed, misuse-proof public API and platform-independent core**:
   - Define `Codec` (`H264`, `H265`), `Config` (`NonZeroU32` width/height,
     frame rate, profile, color primaries/transfer/matrix/range,
     `RateControl`, optional QP floor/ceiling, `FrameDrops`), `Applied`
     settings report, `EncodedFrame`, `DecodedFrame`, and typed `Error` (no
     `anyhow`).
   - Keep pure Annex-B <-> length-prefixed AVCC/HVCC parameter-set extraction
     and framing helpers (reusing `kodecs-h264` and `kodecs-h265` where helpful
     without duplicating bitstream parsing) and config validation outside
     `#[cfg(target_vendor = "apple")]` so Linux merge-queue `just ci` compiles
     and runs thorough unit tests on every host.
2. **Implement Apple VideoToolbox decoder and encoder shells (`#[cfg(target_vendor = "apple")]`)**:
   - Reference `moq-dev/moq`'s `rs/moq-video/src/vt.rs`,
     `decode/backend/videotoolbox.rs`, and `encode/backend/videotoolbox.rs` so
     proven Apple Silicon invariants are preserved:
     - `VTCompressionSession` real-time low-latency configuration,
       `UsingHardwareAcceleratedVideoEncoder` / `Decoder` probing (`vt.rs`),
     - M4/M5-verified rate-control configuration (`MinAllowedFrameQP` /
       `MaxAllowedFrameQP`, `DataRateLimits` vs `FrameDrops::Never` overshoot
       handling),
     - `VTDecompressionSession` format description creation from H.264 SPS/PPS
       and H.265 VPS/SPS/PPS, ordered output handling, and clean session
       invalidation on drop,
     - Zero-copy `CVPixelBuffer` input/output interop alongside CPU NV12/I420
       fallback.
   - Keep unsafe FFI strictly scoped inside private `apple` modules with
     explicit `SAFETY:` comments and RAII `CFRetained` ownership.
3. **Wire workspace and verification**:
   - Add `kodecs-videotoolbox` to workspace `Cargo.toml`, add a `[[package]]`
     entry with `release = false` in `.release-plz.toml` (per `.release-plz.toml`'s
     first-publish rule), and update `README.md` and `llms.txt`.
   - Add `#[ignore = "requires VideoToolbox hardware"]` H.264 and H.265
     encode/decode round-trip, keyframe/rate-control, and H.264 conformance
     tests that run on Apple Silicon (`macos`) and fail loudly if VideoToolbox
     is unavailable.
   - Verify `nix develop --command just ci` on Linux (cross-platform core
     tests + clippy + rustdoc) and full `just ci` plus ignored VideoToolbox
     hardware tests on macOS ARM64.

## Hosts

- macos - compile Apple `objc2-video-toolbox` FFI and run live VideoToolbox H.264/H.265 hardware tests.
- linux - verify Linux merge-queue `just ci` and platform-independent unit tests.

## Related

- [platform-hw-backends](/quest/m2/platform-hw-backends/README.md)
