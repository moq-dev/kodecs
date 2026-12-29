# [M] Create kodecs-mediafoundation for Windows H.264/H.265 hardware video

## Goal

Create a MoQ-independent `kodecs-mediafoundation` workspace crate providing
typed, misuse-proof H.264 and H.265 hardware decoding and encoding on Windows
directly over the `windows` crate's Media Foundation and DXGI/D3D11 bindings
(zero C headers, zero `bindgen`), preserving the COM apartment lifecycle, async
MFT event loop, capability-probed rate control, and zero-copy `ID3D11Texture2D`
interop proven in `moq-dev/moq`'s `moq-video` backend.

Non-goals: Media Foundation webcam capture (`IMFSourceReader`), Windows audio
MFTs (`kodecs-opus` and `kodecs-aac` cover audio), or migrating `moq-video` in
`moq-dev/moq` (separate downstream PR after crates.io release).

## Plan

1. **Design typed, misuse-proof public API and platform-independent core**:
   - Define `Codec` (`H264`, `H265`), `Config` (`NonZeroU32` width/height,
     frame rate, profile, color metadata, `RateControl`, optional QP bounds),
     `Applied` rate-control report, `EncodedFrame`, `DecodedFrame`, and typed
     `Error` (no `anyhow`).
   - Keep pure config validation, MFT rate-control capability selection policy
     (peak-constrained VBR vs CBR fallback when an MFT omits a mode), and
     Annex-B/timestamp tracking helpers outside `#[cfg(target_os = "windows")]`
     so Linux merge-queue `just ci` executes real unit tests on every host.
2. **Implement Windows Media Foundation decoder and encoder shells (`#[cfg(target_os = "windows")]`)**:
   - Reference `moq-dev/moq`'s `rs/moq-video/src/mf.rs`,
     `decode/backend/mediafoundation.rs`, and `encode/backend/mediafoundation.rs`
     so proven Windows MFT invariants are preserved:
     - Scoped RAII COM (`CoInitializeEx`/`CoUninitialize`) and
       `MFStartup`/`MFShutdown` guards, RAII `IMFMediaBuffer` lock guard, and
       clean `IMFShutdown` teardown on drop,
     - `MFT_ENUM_FLAG_HARDWARE` enumeration and async MFT unlock/event loop
       (`METransformNeedInput`, `METransformHaveOutput`,
       `METransformDrainComplete`, `MF_E_TRANSFORM_STREAM_CHANGE`),
     - Capability-probed rate control (prefer peak-constrained VBR with mean =
       max bitrate where listed, falling back to CBR; apply `MinQP`/`MaxQP`
       only where supported; report `Applied` honestly),
     - Zero-copy `ID3D11Texture2D` surface input/output via
       `IMFDXGIDeviceManager` / `MFCreateDXGISurfaceBuffer` alongside
       system-memory NV12 fallback.
   - Keep unsafe COM/MFT FFI strictly scoped inside private `windows` modules
     with explicit `SAFETY:` comments.
3. **Wire workspace and verification**:
   - Add `kodecs-mediafoundation` to workspace `Cargo.toml`, add a `[[package]]`
     entry with `release = false` in `.release-plz.toml`, and update
     `README.md` and `llms.txt`.
   - Add `#[ignore = "requires Media Foundation hardware MFT"]` H.264 and
     H.265 round-trip and decode tests that fail loudly when no hardware MFT is
     present.
   - Verify `nix develop --command just ci` on Linux (including cross-checking
     `x86_64-pc-windows-gnu` where applicable, already installed in
     `flake.nix:60`) and native MSVC `just ci` plus ignored hardware MFT tests
     on Windows (`windows`).

## Hosts

- windows - compile Windows Media Foundation FFI and run native `just ci` and hardware MFT tests.
- linux - verify Linux merge-queue `just ci` and platform-independent unit tests.

## Related

- [platform-hw-backends](/quest/m2/platform-hw-backends/README.md)
