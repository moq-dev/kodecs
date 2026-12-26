# [M] Tighten kodecs-vaapi capability probes, rate-control fallback, and typed open/load errors

## Goal

Make `kodecs-vaapi`'s render-node capability probes agree with encoder and
decoder setup, prevent `RateControl::pick` from requesting an unsupported VA
rate-control mode on non-Intel drivers, and preserve typed `LoadError` /
`OpenDrmDisplayError` causes (with a top-level `load()` probe) so callers on
libva-less or multi-GPU hosts can distinguish missing drivers, DRM permissions,
and unsupported hardware cleanly.

Non-goals: changing VA-API's async submission/receive architecture (landed in
[#636](https://github.com/moq-dev/kodecs/pull/636) / `kodecs-vaapi 0.8.0`),
wedged context recovery or odd 4:2:0 handling (owned by
[vaapi-context-sync-lifecycle-and-odd-420.md](/quest/m1/vaapi-context-sync-lifecycle-and-odd-420.md)),
or extracting a shared `kodecs-dlopen` crate (tracked in
[#655](https://github.com/moq-dev/kodecs/issues/655)).

## Plan

Decided 2026-12-26 (maintainer-delegated):

- ✅ Keep `Encoder::new`, `Decoder::new`, and `Processor::new` returning
  `anyhow::Result` with preserved downcastable `OpenDrmDisplayError` /
  `LoadError` causes (`#[source]` + `.with_context(...)`), add crate-root
  `pub fn load() -> Result<(), LoadError>`, and add an additive
  `decode::probe_limits` returning `decode::Limits` (rejected: introducing a
  breaking typed `OpenError` enum and changing `decode::probe`'s return type —
  [#636](https://github.com/moq-dev/kodecs/pull/636) already shipped
  `kodecs-vaapi 0.8.0`, so an additive minor release avoids forcing a second
  breaking migration on `moq-video`).

Verified defects on `origin/main`:

1. **Encode probe vs open mismatch and unprobed `VA_RC_CBR`**
   (`kodecs-vaapi/src/encode.rs:204-217, 406-445, 1019-1033`):
   - `RateControl::pick(vendor, offered)` returns `RateControl::Constant`
     (`VA_RC_CBR`) for every non-iHD driver without checking `offered & VA_RC_CBR`.
     A driver that offers only `VA_RC_VBR` (or neither CBR nor VBR) fails late
     in `vaCreateConfig` with an opaque `VaError`.
   - `encode::probe(display, codec)` builds `va_config` with only
     `VAConfigAttribRTFormat = YUV420`, omitting both
     `VAConfigAttribRateControl` and H.265's required
     `VA_ENC_PACKED_HEADER_SEQUENCE` (`encode.rs:441-443`). On a multi-GPU host,
     `display::open_first` can pick a node that passes `probe()` and immediately
     fails inside `Encoder::from_display()`.
   - Fix:
     - Change `RateControl::pick(vendor, offered) -> anyhow::Result<Self>` so
       iHD prefers `VA_RC_VBR` then `VA_RC_CBR`, non-iHD prefers `VA_RC_CBR`
       then `VA_RC_VBR`, and a driver reporting `offered != 0` with neither bit
       set fails loud with a clear unsupported rate-control error (keeping
       `offered == 0` / `VA_ATTRIB_NOT_SUPPORTED` falling back to `Constant`
       so drivers omitting the attribute keep working).
     - Run the same rate-control check and H.265 `VA_ENC_PACKED_HEADER_SEQUENCE`
       check inside `encode::probe(display, codec)`, and pass
       `VAConfigAttribRateControl` when probing `va_config` so `probe()` and
       `from_display()` never disagree on node selection.

2. **Decode probe lacks RT-format and picture-dimension limits**
   (`kodecs-vaapi/src/decode.rs:1441-1485, 1739-1778`):
   - Unlike `encode::probe -> Result<Limits>` and
     `kodecs-nvenc::decode::Config::size` (`caps::check`), `decode::probe`
     only checks `vaQueryConfigProfiles` + `vaQueryConfigEntrypoints`
     (`VAEntrypointVLD`). It never verifies `VA_RT_FORMAT_YUV420` on
     `VAConfigAttribRTFormat` and exposes no min/max picture-dimension probe.
   - `Sequence::new` checks `VAConfigAttribMaxPictureWidth` and
     `VAConfigAttribMaxPictureHeight` (`decode.rs:1449-1484`) but never checks
     `VASurfaceAttribMinWidth` / `VASurfaceAttribMinHeight`, unlike
     `encode::limits`.
   - Fix:
     - Verify `VAConfigAttribRTFormat` includes `VA_RT_FORMAT_YUV420` (when the
       driver reports the attribute) in `decode::probe`.
     - Check `VASurfaceAttribMinWidth` / `VASurfaceAttribMinHeight` alongside
       max dimensions in `Sequence::new` (failing loud with
       `DecodeErrorKind::Limit` before creating a doomed context or surfaces).
     - Add an additive `decode::Limits` (`min_width`, `min_height`, `max_width`,
       `max_height`, and `Limits::check(width, height)`) and
       `decode::probe_limits(display, codec, profile: Option<u8>) -> anyhow::Result<Limits>`
       querying the matched VLD profile's config/surface dimension limits
       (leaving `decode::probe` signature intact and non-breaking).

3. **Driver-missing and DRM-open error erasure**
   (`kodecs-vaapi/src/bindings.rs:73`; `kodecs-vaapi/src/lib.rs`;
   `kodecs-vaapi/src/display.rs:72-86, 117-130`;
   `kodecs-vaapi/src/encode.rs:391`; `kodecs-vaapi/src/decode.rs:565`;
   `kodecs-vaapi/src/vpp.rs:103`):
   - `OpenDrmDisplayError` omits `#[source]` on `LibvaUnavailable(LoadError)`,
     `DeviceOpen(io::Error)`, and `VaInitialize(VaError)`, so
     `std::error::Error::source()` is always `None`.
   - `Encoder::new`, `Decoder::new`, `Processor::new`, and `display::open_first`
     stringify `OpenDrmDisplayError` via `anyhow!("...: {e:?}")` or
     `bail!("no DRM render node qualifies (...)")`, discarding the `LoadError`
     and `io::Error` (`EACCES`/`ENOENT`) types from the error chain.
   - `display::open_first` iterates `/dev/dri/renderD*` before calling
     `bindings::load()`, so a libva-less host with no render nodes reports
     `"no DRM render node"` instead of `LoadError`, and one with render nodes
     loops through every node repeating the cached `LoadError` and stringifying
     it.
   - Fix:
     - Add `#[source]` to `OpenDrmDisplayError::{LibvaUnavailable, DeviceOpen, VaInitialize}`
       (and `impl From<LoadError> for OpenDrmDisplayError`), dropping the
       redundant `: {0}` suffix from their `#[error(...)]` messages so
       `anyhow`'s `{:#}` format does not print the underlying cause twice.
     - Expose `pub fn load() -> Result<(), LoadError>` at crate root in
       `kodecs-vaapi/src/lib.rs` (matching `kodecs-alsa::load()` and
       `kodecs-pipewire::load()`).
     - Call `bindings::load().map_err(OpenDrmDisplayError::LibvaUnavailable)?`
       at the start of `display::open_first` so missing `libva-drm.so.2` fails
       immediately with a downcastable `OpenDrmDisplayError::LibvaUnavailable`
       carrying `LoadError` in its `source()` chain.
     - Preserve a typed cause in `display::open_first` when render nodes exist
       but none qualify: retain the first `OpenDrmDisplayError` encountered
       (preferring a `DeviceOpen` / `VaInitialize` open failure over untyped
       probe refusals) and wrap it with
       `.context(format!("no DRM render node qualifies ({})", refused.join("; ")))`
       instead of erasing it via `bail!`, so callers on the default
       `device: None` path (`Encoder::new`, `Decoder::new`, `Processor::open`)
       can still inspect `OpenDrmDisplayError::DeviceOpen` (`EACCES`) or
       `VaInitialize` in the error chain.
     - Replace `.map_err(|e| anyhow!("...: {e:?}"))` / `{e}` in
       `Encoder::new`, `Decoder::new`, and `Processor::new` with
       `.with_context(...)` so the typed cause survives in the error chain.

4. **Mock & unit tests**:
   - Extend `kodecs-vaapi/src/mock.rs` `State` (optional rate-control mask,
     packed-header mask, RT-format mask, and min/max surface attributes) to test
     VBR-only non-iHD drivers, drivers lacking both CBR and VBR, H.265 drivers
     lacking `VA_ENC_PACKED_HEADER_SEQUENCE` during `encode::probe`,
     `decode::probe` / `decode::probe_limits` refusing a profile without
     `VA_RT_FORMAT_YUV420` or outside min/max dimensions, `open_first`
     preserving `OpenDrmDisplayError::DeviceOpen` (`EACCES`) on the default
     `device: None` path, and matching `err.downcast_ref::<OpenDrmDisplayError>()`
     plus `err.chain().find_map(|e| e.downcast_ref::<LoadError>())` (since
     `anyhow::Error::downcast_ref` does not walk `Error::source()`) through
     `Encoder::new`, `Decoder::new`, and `Processor::new`.
   - Verify with `nix develop --command just ci` (including `miri-vaapi`),
     `just semver` (confirming zero breaking changes on `kodecs-vaapi 0.8.x`),
     and `just vaapi` on a VA-API GPU host when available (noting any hardware
     test gap in the PR).

## Hosts

- linux - `kodecs-vaapi` builds and runs mock and Miri tests on Linux

## Related

- [Recover wedged VA-API contexts, retire unsynced surfaces, and fix odd 4:2:0 handling](/quest/m1/vaapi-context-sync-lifecycle-and-odd-420.md) - sibling `m1` VA-API hardening quest
- [#636](https://github.com/moq-dev/kodecs/pull/636) - landed async VA-API pipeline (`kodecs-vaapi 0.8.0`)
- [#655](https://github.com/moq-dev/kodecs/issues/655) - future shared `kodecs-dlopen` loader across Linux FFI crates
