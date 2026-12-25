# [L] Make kodecs-nvenc encode and decode async rings with pinned CUDA staging

## Goal

`kodecs-nvenc` overlaps CPU↔GPU DMA and NVENC/NVDEC execution through a
configurable `submit`/`receive`/`flush` ring API (defaulting to `queue_depth = 1`),
shares and recycles `Arc<cuda::Buffer>` inputs compile-time safely across single
and multi-rung bitrate-ladder encoders, uses pinned host staging
(`cuMemHostAlloc`) and async CUDA streams/events instead of synchronous pageable
transfers, and writes bitstreams and downloaded NV12 frames into caller-reusable
`&mut Vec<u8>` buffers without per-frame 3–12 MB zero-fills.

Non-goals: changing codec/profile support or regressing
[#493](https://github.com/moq-dev/kodecs/issues/493).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` runtime performance audit):

- ✅ Ship the full async `submit`/`receive`/`flush` ring API and pinned CUDA
  staging now, accepting a breaking `kodecs-nvenc` release with downstream
  `moq-video` adoption tracked in
  [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809) (rejected:
  staging-only without async API; two-stage deferral).
- ✅ Use `submit` / `receive(&mut Vec<u8>)` / `try_receive` / `flush` with
  configurable `queue_depth` defaulting to `1` (matches `moq-video`'s `Backend`
  and `kodecs-nvenc::Decoder`, preserves FIFO order, avoids `Ticket` borrow
  conflicts, and keeps live latency at 1 frame by default).
- ✅ Pass shared-owned `Arc<cuda::Buffer>` into `submit` and return it from
  `receive` alongside `Encoded` so both single-encoder pools (`Arc::try_unwrap`)
  and multi-encoder bitrate ladders (`encoders_release_a_shared_input` in
  `kodecs-nvenc/src/encode/test.rs:141-156`) stay zero-copy and compile-time
  safe (rejected: borrowing + internal GPU-to-GPU copy; exclusive `cuda::Buffer`
  ownership that breaks shared-input ladders).
- ✅ Verify directly on `nixos` (RTX 3070 Ti) or `windows` (RTX 5060 Ti) rather
  than gating on [nightly-nvidia](/quest/m1/nightly-nvidia.md) (rejected:
  blocking on CI runners).
- ✅ Preserve the bounded `cuda::Buffers` free-list capacity and per-`parse()`
  NVDEC decode/display callback caps from
  [hw-decode-bounds-and-missing-refs](/quest/m1/hw-decode-bounds-and-missing-refs.md)
  across the async ring redesign (decided 2026-12-25, maintainer-delegated,
  `/quest-plan` untrusted-media audit; rejected: letting async copy-out
  reintroduce unbounded free-list growth or per-call display bursts).

Root causes in `kodecs-nvenc/src/encode.rs`, `kodecs-nvenc/src/cuda.rs`, and
`kodecs-nvenc/src/decode/hardware.rs`:

1. **0-depth lockstep NVENC stalls**: `encode::Encoder` owns a single `output`
   bitstream buffer (`encode.rs:175`) and `encode()` calls `NvEncEncodePicture`,
   immediately blocks in `session.read(self.output)` (`NvEncLockBitstream`),
   copies into a fresh `Vec<u8>`, and unmaps (`:214-238`).
2. **Synchronous NVDEC stalls & pageable CUDA copies**: `decode::Hardware::copy_out`
   (`hardware.rs:229-269`) runs `cuMemcpy2DAsync` and synchronously blocks on
   `device.synchronize(stream)` inside `display_callback`. `cuda::Buffer::upload`
   and `download` (`cuda.rs:341-395`) transfer pageable host memory (forcing an
   extra CUDA driver staging copy), block immediately on `Stream::PER_THREAD`,
   and `download()` allocates + zero-fills `vec![0u8; packed_len]` (3.1–12.4 MB
   per frame).

Design:

- **NVENC async ring**:
  - Add `Config::queue_depth: NonZeroUsize` (default `1`, bounded e.g. `1..=8`).
    Allocate an N-slot ring of NVENC output bitstream buffers (and optional
    internal `cuda::Buffer` + pinned host upload slots for CPU NV12 callers).
  - Replace synchronous `encode(&mut self, input: &cuda::Buffer, force: Force)`
    with:
    - `submit(&mut self, input: Arc<cuda::Buffer>, force: Force)`: registers/maps
      `input` (keeping per-session registration cache so the GPU lock is never
      hit per frame, and preserving `encoders_release_a_shared_input` for
      multi-bitrate ladders sharing one decoded `Arc<cuda::Buffer>`), submits
      `NvEncEncodePicture` into the next ring slot, and retains `input` + its
      mapped handle in the in-flight slot until completion.
    - `receive(&mut self, out: &mut Vec<u8>)` / `try_receive(&mut self, out: &mut Vec<u8>)`
      and `flush()`: locks the oldest completed bitstream slot, writes directly
      into `out`, unmaps the input, and returns `Encoded` metadata alongside the
      returned `Arc<cuda::Buffer>` for immediate zero-copy caller recycling.
    - **Failure & retirement safety**: if a slot fails on `receive` while later
      slots are in flight (`queue_depth > 1`), drain/discard the remaining
      in-flight slots (unmapping and returning their `Arc<cuda::Buffer>`s) and
      force the next submitted picture to be an IDR (or end the session and
      retire every still-mapped `cuda::Buffer` if an unmap/lock error leaves the
      driver holding them).
- **NVDEC async copy-out & pinned host staging**:
  - In `decode::Hardware::copy_out`, record a CUDA event on the decode copy
    stream instead of calling `device.synchronize(stream)` inside
    `display_callback`, and **keep the `Mapped` NVDEC output surface handle
    alive alongside that event until the copy completes** (unmapping only after
    the event finishes, never mid-copy!). Raise `ulNumOutputSurfaces` from 2 to
    cover concurrent mapped copies (`queue_depth + 1` or configurable bound) so
    multi-picture `decode` calls never stall or overwrite an active copy.
  - Guard every `cuda::Buffer` with a pending async copy behind that CUDA event:
    CPU reads wait on the event before reading, GPU consumers synchronize via
    `cuStreamWaitEvent`, and dropping a `Picture` / `cuda::Buffer` early waits
    for its pending copy event to finish before releasing the buffer back to the
    `Buffers` pool (and unmapping the NVDEC surface). Preserve the
    [GPU FFI soundness](/quest/m1/gpu-ffi-dma-and-surface-soundness.md)
    invariant: if waiting on a CUDA event or stream fails after an async copy
    has been enqueued, retire every touched GPU `Buffer` **and** leak its memory
    owner (e.g., `mem::forget(buffer.share())` so `Allocation::drop` never runs
    `cuMemFree` mid-DMA), leak any active `Mapped` handle, and leak the
    `Hardware` decoder (skipping `cuvidDestroyDecoder` on drop/teardown) rather
    than freeing, recycling, unmapping, or destroying mid-DMA. Also preserve the
    bounded `cuda::Buffers` free-list capacity and per-`parse()` NVDEC
    decode/display callback caps from
    [hw-decode-bounds-and-missing-refs](/quest/m1/hw-decode-bounds-and-missing-refs.md).
  - Change `cuda::Buffer::download(&self, dst: &mut Vec<u8>)` (and add a
    reusable pinned host staging buffer wrapper backed by `cuMemHostAlloc` /
    `cuMemFreeHost` for async upload/download without pageable driver staging or
    per-frame 3.1–12.4 MB zero-fills).
- Verify with `just ci` on Linux and run `just nvidia` (plus before/after
  1080p/4K depth-1 vs depth-3 throughput measurements) on `nixos` (RTX 3070 Ti)
  or `windows` (RTX 5060 Ti).
- Optional small cleanups in this same breaking release (since the conflicting
  `kodecs-nvenc` API spike and binding-trimming quests were dropped, decided
  2026-12-25, afk, `/quest-afk`): privatize `pub mod sys` / `pub mod cuvid` and
  drop unconditionally-refused `decode::Config::{chroma, bit_depth}` if trivial
  alongside the ring break.

## Related

- [Clear stale NVDEC timestamp slots across sequence changes, flushes, and unpaired second fields](/quest/m1/nvdec-timestamp-attribution.md) - preserve clearable per-slot `Option<u64>` timestamp tracking
- [VA-API async ring & pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - sibling hardware codec quest
- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - sets bounded `cuda::Buffers` free-list capacity and per-`parse()` NVDEC callback caps to preserve here
- [Nightly NVIDIA tests](/quest/m1/nightly-nvidia.md) - non-blocking automated runner quest
- [#493](https://github.com/moq-dev/kodecs/issues/493) - NVDEC/NVENC concurrent context bug (keep orthogonal/intact)
- [moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809) - downstream `moq-video` adoption
