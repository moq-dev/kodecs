# [M] Narrow kodecs-vaapi to a typed, anyhow-free 0.11 API

## Goal

Ship `kodecs-vaapi 0.11.0` as a narrow, `anyhow`-free, typed FFI crate whose
`libva` bindings stay 100% private and whose error and device/VPP surface aligns
with `kodecs-nvenc`—preserving all existing encode, decode, VPP, DMA-BUF, and
poison-recovery behavior so `moq-dev/moq` migrates once alongside its pending
`0.24` VA-API work.

Non-goals: adding new codecs (e.g. AV1 decode) or platforms; creating a shared
cross-backend `kodecs-media` crate; rewriting the runtime `dlopen` loader
mechanism; restructuring working GPU surface-lifetime or context-poisoning
internals in `decode.rs`, `encode.rs`, or `vpp.rs` beyond what typed errors
and private bindings require.

## Plan

Decided 2026-12-28 (maintainer, `/quest-plan`):

- ✅ **Drop `anyhow` completely** from `kodecs-vaapi` (`Cargo.toml` and all 17
  public `anyhow::Result` functions plus `Error::{Refused, Failed}`), replacing
  with typed `thiserror` errors aligned with `kodecs-nvenc`.
- ✅ **Hide all raw `VA_*` and `cros-libva` bindgen types** (`VAProfile`,
  `VAEntrypoint`, `VAImage`, `VAImageFormat`, `VA_FOURCC_*`, `VA_RT_FORMAT_*`,
  `VA_STATUS_ERROR_DECODING_ERROR`, plus raw `Surface`, `ImageMut`, `UsageHint`,
  and `DrmPrimeSurfaceDescriptor` re-exports) behind typed `vpp` / `dmabuf` /
  `decode` / `encode` APIs so `bindings` is 100% private and
  `#![expect(unnameable_types)]` in `bindings.rs` is deleted. Keep `Display`
  (with `DrmDeviceIterator` and `OpenDrmDisplayError`) as an **opaque typed
  handle** (preserving `Display::open_drm_display`, `Display::open`,
  `Display::ptr_eq`, `Display::query_vendor_string`, and passing `&Display` to
  `decode::probe`, `encode::probe`, and `vpp::probe`), while making all of
  `Display`'s raw bindgen methods (`query_config_profiles`,
  `query_config_entrypoints`, `query_image_formats`, `create_surfaces`)
  `pub(crate)`.
- ✅ **Ship one breaking `0.11.0` release** after `h265-dpb.md` and
  `h265-header-writer.md` land, leaving `kodecs-vaapi/Cargo.toml` at `0.10.x`
  with a `feat(kodecs-vaapi)!:` commit title so `release-plz` performs the
  `0.10 -> 0.11` bump.

### Implementation steps

1. **Remove `anyhow` and unify typed errors (preserving internal recovery signals)**:
   - Remove `anyhow` from `kodecs-vaapi/Cargo.toml`.
   - Keep an internal typed error type (e.g. inside `vpp.rs`, `decode.rs`,
     `encode.rs`) that explicitly carries the `SyncError::ambiguous` and
     `MidPicture` recovery signals (`vpp.rs:259-277`, `decode.rs`, `encode.rs`),
     converting to the public error enum **only after** surface retirement,
     context discard, and processor/decoder poisoning recovery have run.
   - Replace every public `anyhow::Result` across `decode`, `encode`, `vpp`,
     and `dmabuf` (and `Error::{Refused(anyhow::Error), Failed(anyhow::Error)}`)
     with structured, actionable `thiserror` enums (`decode::Error` /
     `DecodeError`, `encode::Error`, `vpp::Error`, `dmabuf::Error`, preserving
     `VaError`, `LoadError`, `OpenDrmDisplayError`, and actionable categories
     like `QueueFull`, `Refused`, `Unsupported`, `Malformed`,
     `MissingReference`, `Limit`, `Driver(VaError)`, and a typed decoding-error
     signal so callers no longer compare against raw
     `VA_STATUS_ERROR_DECODING_ERROR`).

2. **Make `bindings` and low-level `cros-libva` wrappers 100% private**:
   - Stop re-exporting `VAEntrypoint`, `VAImage`, `VAImageFormat`, `VAProfile`,
     `VA_FOURCC_*`, `VA_RT_FORMAT_*`, `VA_STATUS_ERROR_DECODING_ERROR`,
     `Surface`, `ImageMut`, `UsageHint`, and `DrmPrimeSurfaceDescriptor` (and
     its layer/object structs) from `kodecs-vaapi/src/lib.rs`.
   - Keep `Display` as an opaque typed handle (`open_drm_display`, `open`,
     `ptr_eq`, `query_vendor_string`) for `DrmDeviceIterator` and the typed
     `decode::probe(&display, ...)`, `encode::probe(&display, ...)`, and
     `vpp::probe(&display)` entry points, and make `Display`'s raw bindgen
     methods (`query_config_profiles`, `query_config_entrypoints`,
     `query_image_formats`, `create_surfaces`) `pub(crate)`.
   - Delete `#![expect(unnameable_types)]` from `kodecs-vaapi/src/bindings.rs`.
   - Provide clean typed helpers on `dmabuf` / `vpp::Processor` / `decode`
     covering every real downstream `moq-video` usage
     (`rs/moq-video/src/frame/vaapi.rs`, `render/dmabuf.rs`,
     `decode/backend/vaapi.rs`, `encode/backend/vaapi.rs`): a typed pixel/DRM
     format enum (replacing raw `VA_FOURCC_*`/`VA_RT_FORMAT_*` usage), typed
     DMA-BUF import/upload/resize/blit on `vpp::Processor` without exposing raw
     `Surface<D>`/`ImageMut`/`UsageHint`, and typed `ExportedFrame`
     layer/object accessors without leaking `DrmPrimeSurfaceDescriptorLayer`.
   - Preserve zero-copy DMA-BUF encode (`submit_dmabuf`), zero-copy PRIME decode
     export (`receive_exported`) + fallback CPU download (`receive` into
     caller-owned `&mut Vec<u8>`), queue-depth pipelining, dynamic
     `set_bitrate`, and poisoned-context recovery across all existing
     mock-driver, fuzz, and Miri tests.
   - Prune both already-unused entries in `kodecs-vaapi/bindgen.sh`
     (`VARectangle`, `VASurfaceAttribExternalBuffers`,
     `VA_SURFACE_ATTRIB_MEM_TYPE_{USER_PTR,V4L2,VA}`) and any entries made
     unused by narrowing the public API, and regenerate
     `src/bindings/libva.rs` (keeping x86_64 layout assertions intact).

3. **Migration guide, docs, and verification**:
   - Add a `## 0.10 to 0.11` section to `kodecs-vaapi/MIGRATE.md` detailing the
     typed error migration, opaque `Display`, and private-bindings replacements
     (covering the `moq-video` call sites).
   - Update `kodecs-vaapi/README.md`, rustdoc examples, and root `llms.txt` /
     `README.md` if any documented signature changes.
   - Per `AGENTS.md`, verify downstream compatibility before landing by
     compiling `moq-dev/moq`'s `moq-video` (specifically
     `rs/moq-video/src/{decode,encode}/backend/vaapi.rs`, `frame/vaapi.rs`, and
     `render/dmabuf.rs`) against this branch using a temporary
     `[patch.crates-io]` override (never landed in `moq-dev/moq`), confirming
     no missing typed helper or surface capability remains.
   - Run `nix develop --command just ci` (including `just miri kodecs-vaapi`,
     clippy, doctests, and unit/mock tests).
   - Run `just vaapi` on an Intel/AMD GPU host if available; otherwise note the
     GPU hardware verification gap in the PR.

## Hosts

- linux - `just miri kodecs-vaapi` and `just ci` run on Linux (plus `just vaapi` on an Intel/AMD render node when available)

## Required

- [H.265 DPB](/quest/m2/kodecs-vaapi-rewrite/h265-dpb.md)
- [H.265 header writer](/quest/m2/kodecs-vaapi-rewrite/h265-header-writer.md)

## Related

- [nightly VA-API](/quest/m1/nightly-vaapi.md)
