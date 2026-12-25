# [L] Spike: Unify kodecs-vaapi around lazy Picture handles and a narrow high-level API

## Goal

Implement as a breaking spike and evaluate while and after implementing whether collapsing `kodecs-vaapi`'s 4-method dual-mode decoder and 3 error types into one `decode()`/`flush()` returning lazy `Picture` handles, making low-level VA/surface/blit types private, removing `anyhow::Error` boundary leaks, and making `vpp::Processor::resize` one-step cuts ~450 LOC across `kodecs-vaapi` and `moq-video` while eliminating silent decode-error swallowing and GPU surface leaks on export retry.

Build the full breaking change in a draft PR (no compatibility shims), verify against `moq-video` via an untracked `[patch.crates-io]` override (never committed) plus `just ci` and `just vaapi` (or note GPU verification gap if the host lacks Intel/AMD hardware), report the real before/after diff (net LOC delta in `kodecs-vaapi` + `moq-video`, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: changing encoder rate control/packed headers/framerate-0 semantics ([moq-dev/kodecs#475](https://github.com/moq-dev/kodecs/pull/475)), changing GPU probing order, or fixing [moq-dev/kodecs#467](https://github.com/moq-dev/kodecs/issues/467) (`default-features = false` on `kodecs-h264`).

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike and evaluate the real implementation + downstream diff before merging or dropping (rejected: dropping; keeping the 4-method dual-mode decoder with compatibility wrappers).
- ✅ Make `Surface`, `ImageMut`, `UsageHint`, `VAProfile`, `VAEntrypoint`, `VAImage`, `VAImageFormat`, `VA_FOURCC_*`, `VA_RT_FORMAT_*`, `VA_STATUS_ERROR_DECODING_ERROR`, `DrmPrimeSurfaceDescriptor*`, and `Processor::blit` private, keeping `Display` minimal (just `open_drm_display`/`open` for passing to `decode::probe`/`encode::probe`/`vpp::probe`, beside `DrmDeviceIterator`), because `moq-video` uses zero of those low-level types (rejected: keeping concrete `Surface` and `Processor::blit` public).

Changes to build and evaluate:

1. **Unified lazy `Picture` decoder** (`kodecs-vaapi/src/decode.rs:189-256,464-567`):
   - Replace `decode`, `decode_exported`, `flush`, `flush_exported`, `Frame`, `ExportedFrame`, `DecodeError<F>`, and `DecodeExportedError` with a single `decode(&mut self, annex_b: &[u8], timestamp: u64) -> Result<Vec<Picture>, DecodeError>` and `flush(&mut self) -> Result<Vec<Picture>, DecodeError>`.
   - `Picture` holds `Arc<PooledSurface>` plus `width`, `height`, and `timestamp`, and exposes `.export() -> Result<PrimeNv12<'_>, ExportError>` (validating composed single-object NV12 PRIME layout once inside `kodecs-vaapi`, deleting `moq-video/src/frame/vaapi.rs:306-346`'s re-validation) and `.download() -> Result<Nv12, VaError>` (or `DownloadError`). Preserve the [GPU FFI soundness](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) invariant: if `Picture` remains `Sync`, keep per-surface `Mutex<()>` serialization around `vaDeriveImage`/mapping in `download(&self)`.
   - Distinguish decode failure (`VA_STATUS_ERROR_DECODING_ERROR` on sync -> typed `ExportError::DecodingFailed` or surfaced cleanly without requiring raw `VA_STATUS_ERROR_DECODING_ERROR` imports) from driver export refusal, and never leave failed surfaces queued in the decoder.
2. **One-step `vpp::Processor::resize`** (`kodecs-vaapi/src/vpp.rs`):
   - Replace `import` + `resize(&input, ...)` (which returned an `ExportedFrame` with fake `timestamp: 0`) with one-step `Processor::resize(&self, input: DmaBuf, size: (u32, u32), input_color: Option<Color>, output_color: Option<Color>) -> Result<Picture, Error>` returning a `Picture` (no fake `timestamp: 0`, or timestamp-free `SurfacePicture` / `Picture` shared with decoder — evaluate during the spike whether decoder's `Picture` carries `timestamp` or `Decoded { timestamp, picture }` so VPP doesn't invent a timestamp!).
3. **Narrow public surface & typed errors** (`kodecs-vaapi/src/lib.rs:64-145`, `surface.rs`, `picture.rs:34-215`):
   - Delete unnameable `pub trait SurfaceMemoryDescriptor` and replace `Surface<D>` internally with a concrete `Surface` owning `Option<DmaBuf>`, simplifying `picture.rs`.
   - Hide `Surface`, `ImageMut`, `UsageHint`, `VA*`, `DrmPrimeSurfaceDescriptor*`, and `Processor::blit`; keep `Display` minimal for probing (`open_drm_display`, `open`) alongside `DrmDeviceIterator`.
   - Replace `anyhow::Error` in public error types (`Error::Refused`/`Failed`, `DecodeError`, `vpp::probe`, `Processor::new`/`open`, `encode::*`, `decode::*`) with concrete typed error enums (and check if `anyhow` can drop from `kodecs-vaapi`'s public API or dependencies completely).
4. **Verify & evaluate**:
   - Update tests, mock tests, klaw DPB models, and `vaapi_h264`/`vaapi_h265` fuzz targets.
   - Run `nix develop --command just ci`, `just miri`, and `just vaapi` on Intel/AMD hardware when available (note any host GPU gap in the PR).
   - Port `moq-video` (`decode/backend/vaapi.rs`, `frame/vaapi.rs`, `encode/backend/vaapi.rs`) locally against an untracked `[patch.crates-io]` override to verify the real ~205 LOC downstream deletion and check for any lifetime/borrowing friction on `Picture::export()` -> `DmaBuf`.
   - Report in the draft PR: net LOC delta (`kodecs-vaapi` + `moq-video`), before/after call-site snippets, bug classes eliminated, and any friction (especially `Picture` vs `timestamp` across `decode` and `vpp`, and `PrimeNv12` lifetime when adopting into `moq-video`'s `Arc`-backed `DmaBuf`), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Hosts

- linux - `just vaapi` needs an Intel or AMD GPU
