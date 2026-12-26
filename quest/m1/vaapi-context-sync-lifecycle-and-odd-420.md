# [M] Recover wedged VA-API contexts, retire unsynced surfaces, and fix odd 4:2:0 handling

## Goal

Recover from failed render/end calls in `kodecs-vaapi` without reusing a
wedged context. Restart a rebuilt encoder at an IDR with fresh coded buffers.
Keep every resource that GPU DMA might still touch alive and out of circulation,
while recycling normally after confirmed completion, even on corrupt pictures.
Reject empty or odd 4:2:0 imports, NV12 resizes and downloads before they can
truncate a chroma row or split a UV pair.

Keep the asynchronous submit/receive pipeline from [#636](https://github.com/moq-dev/kodecs/pull/636).

## Plan

Decided 2026-12-26 (afk, /quest-afk): **Option A (amended) — retire and
replace with `vaQuerySurfaceStatus` and a one-job bound per session.**

- After **every** failed `vaSyncSurface`, query the same surface with
  `Surface::ready()` (`surface.rs`). Only `Ready` or `Skipped` confirms completion.
  Report the original failure and recycle normally in either case. iHD can
  return `VA_STATUS_ERROR_DECODING_ERROR` or `VA_STATUS_ERROR_OPERATION_FAILED`
  after waiting for idle. Poisoning on the error code alone would kill healthy
  sessions and break the recovery documented in `kodecs-vaapi/MIGRATE.md` for 0.8.
- For any other status, including an unknown status or a query error, assume
  DMA is still in flight. Retire the entire job and replace its resources.
  Keep a `Display` clone with it so the last owner cannot call `vaTerminate`.
  Never destroy, overwrite or return live resources to a pool, even on drop.
- Allow at most one retired job per session across context, size and sequence
  changes. Recheck its completion before retiring another. Release the first
  only once confirmed idle. If it is still busy or completion is unknown,
  permanently fail the session, stop allocating replacements and keep all
  outstanding DMA resources safe through teardown, leaking them if necessary.
  This permits recovery from one transient failure while bounding what a peer
  can strand on a lost device.

### Preserve ownership across failed waits

- **Encode** (`encode.rs`). `Slot::sync` sets `job.synced = true` before waiting,
  so `recover` skips the failed wait and drops the job and input share. Track
  completion separately from failure for receive, flush, recovery and drop.
  Query the direct import for `Source::Direct` and the slot input otherwise.
  Retain the input surface, staging image, coded buffer, target and reference
  reconstruction surfaces, and the `Arc<DmaBuf>` share. A producer must be
  unable to `Arc::try_unwrap` and overwrite live memory. Track both recon
  indices per job across ring rotation and keep retired surfaces out of new
  reference chains. Apply the same policy to the upload cleanup sync in
  `submit_nv12` when `submit_source` fails before installing a job. Protect
  that upload's input and staging image before changing the pending slot index.
- **Decode** (`decode.rs`). `Target::sync` takes `pending` and drops the pinned
  references even on error. Retain the target and all its pinned
  `Arc<PooledSurface>` references together on ambiguous failure, including
  during `receive`, `receive_exported`, `retire` and `Target::drop`. Preserve
  `Target::failed` so later references report `MissingReference`. Also protect
  the owned surface on a failed `ExportedFrame::from_surface` sync.
- **Borrowed surfaces** (`vpp.rs`, `image.rs`, `surface.rs`, `pool.rs`). Flag
  retired surfaces as in `kodecs-nvenc`'s `cuda::Buffer`. Refuse reuse and
  honour the flag in both `PooledSurface::drop` and `Surface::drop`. Keep the
  backing descriptor and display alive as well as the VA handle. For a failed
  `run_blit` wait, protect both input and output before `Processor::convert`
  evicts the destination. Cover `blit`, `resize` and encoder conversion.
  `ImageMut::put` currently has only a surface ID and a phantom borrow. Give
  it access to the borrowed surface's status and retirement state and retain
  the submitted `Created` image with the destination on ambiguous failure.

### Recover a wedged context

After a successful `vaBeginPicture`, a failed `vaRenderPicture` or
`vaEndPicture` can leave a context mid-picture. Invalidate it as
`Processor::convert` already does. Rebuild before the next submission.

- In `Encoder::encode_surface` propagate which stage failed. Finish or safely
  discard pending slots under the sync policy above before rebuilding. Recreate
  **every** slot's `EncCodedBuffer` on the new context, clear `reference`, set
  `counter = 0` and `reset_rate_control = true`. Update `submit_nv12`,
  `submit_dmabuf` and the 0.8 recovery notes, including when input shares
  remain pinned. Preserve normal depth-one P-picture recovery after confirmed
  completion and the existing deeper-queue discard rules.
- In decode `run`, invalidate the affected `Sequence` context for both H.264
  and H.265. Preserve queued output. The old context ordered reference reads
  only within that context. Sync pending reference pictures before a new
  context names them and reject any failed reference.

### Validate dimensions

In `dmabuf.rs`, require nonzero even width and height for `YUV420` and
`YUV420_10` render targets in `DmaBuf::import_owned` before creating surfaces.
This covers public `import`, including struct literals and `from_prime_cropped`
results, and both `Arc<DmaBuf>` paths in `submit_dmabuf`. Leave RGB and 4:2:2
rules unchanged. Check NV12 dimensions in `Processor::resize` before allocating
a destination and in `pack_nv12` before changing the output or copying
`height / 2` rows of `width` chroma bytes.

### Verification

- Extend `kodecs-vaapi/src/mock.rs` to leave a context wedged on injected
  render/end failures. Check coded-buffer ownership, IDR and rate-control
  reset across the ring and reference completion across decoder contexts.
  In `encode/test.rs` update `a_refused_dmabuf_is_told_from_a_failed_encode`
  so both "submit the encode" cases require an IDR. Import and VPP failures
  before encode begins must still respect the original keyframe request.
- Replace the mock's global `busy` with per-surface state. Today
  `vaSyncSurface` clears `pending` and `references` even on error. Keep that
  behaviour for completed errors and add an ambiguous failure mode retaining
  both. Exercise Ready, Skipped, busy and query failure. Check repeated corrupt
  pictures recycle, a replacement can finish while the first job is busy,
  confirmed completion frees the retirement slot and a second overlapping
  failure permanently stops the session.
- Assert live handle IDs directly after recovery and drop, including staging,
  coded and reference resources. Check no premature reuse, producer unwrap or
  display termination. A retained display prevents the mock's termination
  checks from running. Name intentional leaks `leaks_*` and exclude them from
  every normal VA-API Miri shard in `just/gate.just`. Run them separately with
  `-Zmiri-disable-isolation -Zmiri-ignore-leaks`, checking that tests ran as
  the NVENC recipe does.
- Test odd width, odd height, zero and valid even sizes through direct and
  cropped imports, encoder imports, resize and packing. Include odd RGB input.
- Run `nix develop --command just ci`, `just miri kodecs-vaapi` and `just vaapi`
  on a VA-API host when available. Note any hardware gap in the PR.

## Hosts

- linux - `kodecs-vaapi` builds and runs mock tests on Linux
