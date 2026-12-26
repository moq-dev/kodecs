# [M] Recover wedged VA-API contexts, retire unsynced surfaces, and fix odd 4:2:0 handling

## Goal

Failed VA-API render/end calls in `kodecs-vaapi` never leave an encoder or
decoder `VAContext` wedged mid-picture (and encoder context rebuilds cleanly
recreate the coded buffer and restart at an IDR), failed `vaSyncSurface` calls
where GPU DMA may still be in flight never destroy or recycle surfaces/images
(while completed-with-error statuses such as `VA_STATUS_ERROR_DECODING_ERROR`
still recycle surfaces normally), and 4:2:0 DMA-BUF imports and NV12 resize /
download paths handle odd dimensions without truncating or splitting chroma.

Non-goal: changing VA-API's async pipeline architecture (owned by
[vaapi.md](/quest/m2/hw-async-pipeline/vaapi.md)).

## Plan

Verified defects:

1. **Wedged `VAContext` on `vaRenderPicture` / `vaEndPicture` failure**
   (`kodecs-vaapi/src/encode.rs`: `Encoder::encode_surface`;
   `kodecs-vaapi/src/decode.rs`: `run`):
   - **State sequence**: Call `vaBeginPicture` successfully, then hit a driver
     error in `vaRenderPicture` or `vaEndPicture`. `Processor::convert`
     (`kodecs-vaapi/src/vpp.rs`) already discards its cached `VAContext` on
     mid-picture error because a failed picture leaves a `VAContext` wedged,
     but `Encoder::encode_surface` and decode `run` keep reusing the wedged
     `VAContext`.
   - **Encoder rebuild coupling**: In `Encoder`, `self.coded` (`EncCodedBuffer`,
     `kodecs-vaapi/src/buffer.rs`: `EncCodedBuffer::new`) is allocated on
     `self.context`, and a fresh encoder `VAContext` has no prior reference or
     rate-control history. Rebuilding `self.context` therefore also requires
     recreating `self.coded` on the new context, clearing `self.reference`,
     forcing the next picture to be an IDR (`self.counter = 0`), and setting
     `self.reset_rate_control = true` — updating the recovery contract in
     `Encoder::encode_nv12` / `Encoder::encode_dmabuf` and the `"submit the
     encode*"` cases in `a_refused_dmabuf_is_told_from_a_failed_encode`
     (`kodecs-vaapi/src/encode/test.rs`).
   - **Observable failure**: Subsequent valid frames fail repeatedly in
     `vaBeginPicture` / `vaRenderPicture` on the wedged context instead of
     recovering on a fresh context.

2. **GPU DMA use-after-destroy / premature reuse on ambiguous `vaSyncSurface` failure**
   (`kodecs-vaapi/src/encode.rs`: `Encoder::encode_surface`;
   `kodecs-vaapi/src/decode.rs`: `run`, `ExportError::Sync`, `export_all`;
   `kodecs-vaapi/src/image.rs`: `ImageMut::put`;
   `kodecs-vaapi/src/vpp.rs`: `Processor::resize`, `run_blit`):
   - **State sequence**: `vaEndPicture` (or `vaPutImage` in `ImageMut::put`)
     succeeds, submitting GPU DMA referencing surfaces/buffers/images, and then
     `vaSyncSurface` returns a status that does **not** guarantee GPU work has
     finished (e.g., `VA_STATUS_ERROR_OPERATION_FAILED`,
     `VA_STATUS_ERROR_TIMEDOUT`, driver hang/reset).
   - **Completed-with-error distinction**: `VA_STATUS_ERROR_DECODING_ERROR`
     reports that the GPU *finished* decoding and encountered stream corruption
     (already handled in `ExportError::Sync` and `export_all` in
     `kodecs-vaapi/src/decode.rs`). Treating `VA_STATUS_ERROR_DECODING_ERROR` as
     in-flight DMA would leak a full NV12 surface (~3 MB at 1080p, ~12 MB at 4K)
     on every corrupt picture of a lossy stream; completed-with-error statuses
     must continue recycling surfaces normally.
   - **Observable failure**: For sync errors where DMA may still be running:
     - `encode_surface` immediately drops an in-place `Surface<DmaBuf>`
       (`vaDestroySurfaces` + closing its DMA-BUF fd), returns `self.input` via
       `Lent::drop`, and leaves `self.recon[recon_idx]` and `self.coded` in
       place for immediate reuse.
     - `decode::run` drops `handle`, returning the in-flight surface to
       `SurfacePool`.
     - `ImageMut::put` drops `Created`, calling `vaDestroyImage` while
       `vaPutImage` DMA may still read the staging image.
     - `Processor::resize` drops `output` back into `SurfacePool` (or destroys
       it when `destinations.retain` drops the `Destination`) while the blit may
       still write it.

3. **Odd 4:2:0 dimensions in `DmaBuf::import`, `Processor::resize`, and `pack_nv12`**
   (`kodecs-vaapi/src/dmabuf.rs`: `DmaBuf::import`, `DmaBuf::from_prime_cropped`;
   `kodecs-vaapi/src/vpp.rs`: `Processor::resize`;
   `kodecs-vaapi/src/decode.rs`: `pack_nv12`):
   - **State sequence**:
     - Build a 4:2:0 `DmaBuf` with odd `width` or `height` (either via
       `DmaBuf::from_prime_cropped` or directly via public struct fields, as
       PipeWire callers and `kodecs-vaapi/src/encode/test.rs` do) and pass it to
       `DmaBuf::import`.
     - Or pass an odd size (e.g., `(641, 361)`) or `(0, 0)` to
       `Processor::resize` (which allocates an NV12 output surface and returns
       an `ExportedFrame`), then call `ExportedFrame::download` -> `pack_nv12`.
   - **Observable failure**: `pack_nv12` truncates `chroma_rows = height / 2`
     and copies `width` (odd) bytes per chroma row, dropping the final chroma
     row and splitting the last U/V pair; odd 4:2:0 DMA-BUFs bypass validation
     at `DmaBuf::import`.

Implementation steps:

1. Rebuild the `VAContext` (or invalidate it for lazy recreation on the next
   frame) whenever `vaRenderPicture` or `vaEndPicture` fails after
   `vaBeginPicture` in both `encode.rs` and `decode.rs` (matching `vpp.rs`):
   - In `Encoder::encode_surface`, when rebuilding `self.context`, also recreate
     `self.coded` on the new context, clear `self.reference = None`, set
     `self.counter = 0` (making the next picture an IDR), and set
     `self.reset_rate_control = true`. Update the recovery doc comments on
     `Encoder::encode_nv12` / `Encoder::encode_dmabuf` and the `"submit the
     encode*"` cases in `a_refused_dmabuf_is_told_from_a_failed_encode`
     (`kodecs-vaapi/src/encode/test.rs`) to assert a keyframe after mid-picture
     encode failure while preserving non-keyframe recovery for pre-begin
     refusals (`"import*"`, VPP failures).
2. Apply the settled sync-failure policy (see `## Waiting`) across `encode.rs`,
   `decode.rs`, `image.rs`, and `vpp.rs`:
   - Recycle surfaces normally when `vaSyncSurface` reports a completed-with-error
     status (`VA_STATUS_ERROR_DECODING_ERROR`).
   - Only for sync failures where GPU DMA may still be in flight (e.g.,
     `VA_STATUS_ERROR_OPERATION_FAILED`, `VA_STATUS_ERROR_TIMEDOUT`), retire/leak
     the unsynced surface, coded buffer, or `VAImage` (or poison the session per
     the Maintainer choice) so it is never destroyed or recycled to `SurfacePool`
     while DMA may still touch it.
3. Validate nonzero even dimensions for 4:2:0 formats in `DmaBuf::import` (which
   covers both `DmaBuf::from_prime_cropped` and direct struct-literal `DmaBuf`
   callers), and reject odd or zero dimensions up front in `Processor::resize`
   (which allocates NV12) and `pack_nv12` (matching `Encoder::new` and
   preventing split UV pairs before allocating a destination context).
4. Extend the VA-API mock (`kodecs-vaapi/src/mock.rs`) to:
   - Track context ownership of `EncCodedBuffer` and reject P-frames submitted
     on a brand-new encoder `VAContext` with no prior IDR.
   - Inject failures in `vaRenderPicture`, `vaEndPicture`, and `vaSyncSurface`
     (both `VA_STATUS_ERROR_DECODING_ERROR` and `VA_STATUS_ERROR_OPERATION_FAILED`),
     verifying context recreation, coded-buffer recreation + IDR recovery,
     normal surface recycling on `DECODING_ERROR` (no leak across repeated
     corrupt pictures), and non-destruction / non-recycling on ambiguous sync
     errors.
   - Add unit tests covering odd/zero 4:2:0 dimensions through direct
     `DmaBuf::import`, `DmaBuf::from_prime_cropped`, `Processor::resize`, and
     `pack_nv12`.
5. Verify with `nix develop --command just ci` (and `just vaapi` on a VA-API
   host when available; otherwise note the hardware test gap in the PR).

## Waiting

- Maintainer: When `vaSyncSurface` fails with a status where GPU DMA may still be in flight (excluding completed-with-error statuses like `VA_STATUS_ERROR_DECODING_ERROR`, which recycle normally), how should `kodecs-vaapi` handle the in-flight VA handles?
  - Retire and leak only the unsynced surface/image/coded-buffer handle and allocate a fresh replacement (Recommended) - matches `kodecs-nvenc/src/cuda.rs`'s sync-failure contract, prevents GPU DMA use-after-destroy without leaking on `DECODING_ERROR`, and allows callers to recover on subsequent frames
  - Poison the entire `Encoder` / `Decoder` / `Processor` session on an ambiguous `vaSyncSurface` error (refusing further calls and leaking only the in-flight handles on drop) - avoids allocating replacement buffers after a GPU hang, but requires callers to recreate the session on any transient sync error

## Hosts

- linux - `kodecs-vaapi` builds and runs mock tests on Linux

## Related

- [Pipeline kodecs-vaapi encode and decode with reusable staging](/quest/m2/hw-async-pipeline/vaapi.md) - active PR refactors `encode.rs`, `decode.rs`, `image.rs`, and `dmabuf.rs`; coordinate or rebase cleanly against it
