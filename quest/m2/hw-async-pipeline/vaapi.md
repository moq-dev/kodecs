# [L] Make kodecs-vaapi encode and decode async rings with pooled staging

## Goal

`kodecs-vaapi` overlaps CPU upload, VA-API hardware encode/decode, and DMA
readback through a configurable `submit`/`receive`/`flush` ring API (defaulting
to `queue_depth = 1`), shares and recycles `Arc<DmaBuf>` inputs compile-time
safely on completion, reuses `VAImage` staging objects, removes duplicate
`surface.sync()` stalls, and writes bitstreams and CPU NV12 readbacks into
caller-reusable `&mut Vec<u8>` buffers without per-frame 3–12 MB zero-fills.

Non-goals: adding new codecs or AV1 decode, or changing VA-API scope/profile
support.

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Ship the full async `submit`/`receive`/`flush` ring API and pooled staging
  now, accepting a breaking `kodecs-vaapi` release with downstream `moq-video`
  adoption tracked in [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809)
  (rejected: staging-only without async API; two-stage deferral).
- ✅ Use `submit` / `receive(&mut Vec<u8>)` / `try_receive` / `flush` with
  configurable `queue_depth` defaulting to `1` (matches `moq-video`'s `Backend`
  and `kodecs-nvenc::Decoder`, preserves FIFO order, avoids `Ticket` borrow
  conflicts, and keeps live latency at 1 frame by default).
- ✅ Pass shared-owned `Arc<DmaBuf>` into `submit_dmabuf` and return it from
  `receive` alongside `Encoded` so PipeWire leases recycle compile-time safely
  and multi-rung bitrate ladders can share one zero-copy DMA-BUF across
  encoders (rejected: borrowing + internal VPP blit copy; exclusive ownership
  that blocks multi-rung sharing).
- ✅ Verify directly on `desktop` (Intel + AMD render nodes) rather than gating
  on [nightly-vaapi](/quest/m1/nightly-vaapi.md) (rejected: blocking on CI
  runners).
- ✅ Bundle typed `DecodeErrorKind` (replacing `anyhow::Error` erasure in
  `DecodeError`) and `#[non_exhaustive]` `decode::Config` with configurable
  `max_size`/`max_level` into this breaking `kodecs-vaapi` release so
  `moq-video` ([moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809))
  takes one breaking migration instead of two (decided 2026-12-25,
  maintainer-delegated, `/quest-plan` audit; rejected: shipping a separate
  breaking `kodecs-vaapi` error-taxonomy release).
- ✅ Enforce at most one coded picture per `Decoder::submit` access unit in this
  breaking `m2` release (building on the non-breaking 32-picture per-call cap in
  [hw-decode-bounds-and-missing-refs](/quest/m1/hw-decode-bounds-and-missing-refs.md)),
  returning `DecodeErrorKind::Limit` on multi-picture access units (decided
  2026-12-25, maintainer-delegated, `/quest-plan` untrusted-media audit;
  rejected: enforcing single-picture refusal in non-breaking `m1`).

Root causes in `kodecs-vaapi/src/encode.rs` and `kodecs-vaapi/src/decode.rs`:

1. **0-depth lockstep stalls**: `Encoder` holds one `input` surface and one
   `coded` buffer and blocks in `picture.sync()` (`encode.rs:724`) on every
   frame. `Decoder::run` (`decode.rs:1311`) blocks in `picture.sync()` on every
   decoded picture, and `read_back` (`decode.rs:1398`) calls `surface.sync()` a
   **second** time.
2. **Per-frame staging & zero-fill churn**: `upload_nv12` (`encode.rs:1059-1085`)
   runs `vaCreateImage → vaMapBuffer → copy → vaPutImage → vaDestroyImage` per
   frame; `concat_coded` (`encode.rs:762`) allocates an unsized `Vec::new()`;
   `decode::read_back` (`decode.rs:1416-1449`) calls `query_image_formats()` +
   `vaCreateImage`/`vaGetImage`/`vaDestroyImage` per frame on non-derivable tiled
   surfaces and allocates + zero-fills `vec![0u8; w * h * 3 / 2]` (3.1 MB @
   1080p / 12.4 MB @ 4K → `mmap` + 750–3,000 minor page faults/frame).

Design:

- **Encoder async ring**:
  - Add `Config::queue_depth: NonZeroUsize` (default `1`, bounded to hardware
    ring capacity e.g. `1..=8`). Allocate an N-slot ring of input surfaces,
    reusable `VAImage` upload staging buffers, and `EncCodedBuffer`s (keeping
    the recon reference surface ring intact).
  - Replace synchronous `encode_nv12` / `encode_dmabuf` with:
    - `submit_nv12(&mut self, nv12: &[u8], keyframe: bool)` (uploads into the
      next free input surface via its persistent `VAImage`, submits VA picture,
      returns without syncing).
    - `submit_dmabuf(&mut self, buffer: Arc<DmaBuf>, keyframe: bool)` (takes a
      shared-owned `Arc<DmaBuf>`—enabling both single-encoder zero-copy lease
      recycling via `Arc::try_unwrap` and multi-rung bitrate ladders sharing one
      frame—and retains it in the in-flight slot until the GPU completes).
    - `receive(&mut self, out: &mut Vec<u8>)` / `try_receive(&mut self, out: &mut Vec<u8>)`
      and `flush()`: syncs the oldest in-flight slot, appends coded segments
      directly into `out` (pre-reserved to total segment length), and returns
      `Encoded` metadata alongside any returned `Option<Arc<DmaBuf>>` so
      `moq-video` immediately releases/recycles the PipeWire lease.
    - **Failure recovery in flight**: at `queue_depth == 1`, keep the existing
      single-frame recovery guarantee (`encode.rs:505-508`: a failed P keeps the
      prior reference; a failed IDR forces the next call to be an IDR). At
      `queue_depth > 1`, if slot `N` fails at `receive` (e.g. coded-buffer
      overflow), subsequent slots `N+1..` already predicted from `N`—so sync and
      discard all remaining in-flight slots (releasing/returning their
      `Arc<DmaBuf>` handles so leases never leak), clear `self.reference`, and
      force the next submitted picture to be an IDR. Document and test this
      recovery contract.
- **Decoder async pipeline & pooled readback**:
  - Remove the synchronous `picture.sync()` from `decode::run` (`decode.rs:1311`),
    deferring `surface.sync()` to output consumption (`receive` / `ExportedFrame`
    export or download), eliminating the double sync and letting the GPU decode
    ahead across DPB surfaces.
  - Unify `Decoder` to `submit(&mut self, access_unit: &[u8], timestamp: u64)` +
    `receive(&mut self, out: &mut Vec<u8>)` / `receive_exported(&mut self)` +
    `flush()`, caching the NV12 `VAImageFormat` and a reusable staging `VAImage`
    on `Sequence` instead of calling `query_image_formats()` + `vaCreateImage`/
    `vaDestroyImage` per frame, and writing packed NV12 directly into `out`
    (no 3–12 MB zero-fill). Preserve the
    [GPU FFI soundness](/quest/m1/gpu-ffi-dma-and-surface-soundness.md)
    invariant: serialize per-surface `vaDeriveImage`/map/unmap/destroy on any
    `Sync` exported frame handle.
  - **Typed decode error taxonomy & configurable decode bounds**: replace
    `DecodeError.error: anyhow::Error` (`decode.rs:218-224`, plus stringifying
    `anyhow!("parse SPS: {e}")` erasure in `decode/h265.rs:202-215`) with a
    typed `#[non_exhaustive]` `DecodeErrorKind` distinguishing `Unsupported`,
    `Malformed`, `MissingReference`, `Limit`, and `Driver(VaError)` / `Surface`
    causes (preserving `std::error::Error::source()`), so `moq-video` can tell
    permanent `UnsupportedCodec` apart from transient missing-reference or
    corrupt-AU loss. Mark `decode::Config` `#[non_exhaustive]` and expose
    configurable `max_size: Option<(u32, u32)>` / `max_level` fields building on
    the hard default ceilings landed in
    [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md),
    and enforce at most one coded picture per `Decoder::submit` access unit
    (returning `DecodeErrorKind::Limit` on a second coded picture instead of
    `m1`'s transitional 32-picture multi-frame cap).
- Verify with `just ci` on Linux and run `just vaapi` plus before/after 1080p/4K
  depth-1 vs depth-3 throughput measurements on `desktop` (Intel + AMD render
  nodes).

## Hosts

- linux - VA-API is Linux-only

## Related

- [Fix kodecs-vaapi H.265 PicLatencyCount ordering and H.264 ref list modification](/quest/m1/vaapi-dpb-latency-and-rplm.md) - sibling VA-API decode DPB/RPLM fixes
- [Fix kodecs-vaapi VPP RGB range, chroma siting, untagged P010 refusal, and visible crop](/quest/m1/vaapi-vpp-color-crop-and-p010.md) - preserve untagged `P010` refusal, explicit RGB/chroma VPP properties, and `surface_region` crop (and optionally drop uncropped `DmaBuf::from_prime` in this breaking bump)
- [NVENC async ring & pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - sibling hardware codec quest
- [Nightly VA-API tests](/quest/m1/nightly-vaapi.md) - non-blocking automated runner quest
- [Zero-alloc H.264 slice headers & VA-API single-scan](/quest/m2/h264-streaming-slice-header.md) - removes triple-scan in `kodecs-vaapi/src/decode.rs`
- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - lands non-breaking default bounds and missing-reference refusal first
- [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809) - downstream `moq-video` adoption
