# [M] Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download

## Goal

Prevent mid-DMA `cuMemFree`, pool recycling, `cuvidUnmapVideoFrame64`, and
`cuvidDestroyDecoder` on failed `cuStreamSynchronize` in `kodecs-nvenc`
(`decode::Hardware::copy_out`, `cuda::Buffer::{copy_from,upload,download}`),
and serialize concurrent `ExportedFrame::download(&self)` `vaDeriveImage`
mappings per surface in `kodecs-vaapi` while correcting `ExportedFrame`'s
libva thread-safety docs—all with zero breaking public API changes.

Non-goals: async ring redesigns or public API changes (owned by
[NVENC async ring](/quest/m2/hw-async-pipeline/nvenc.md) and
[VA-API async ring](/quest/m2/hw-async-pipeline/vaapi.md)).

## Plan

Decided 2026-12-25 (maintainer, `/quest-plan` code/docs/TCB audit):

- ✅ Fix these GPU FFI soundness bugs standalone in `m1` now and record the
  invariants in the overlapping `m2` quests so later refactors preserve them
  (rejected: deferring soundness fixes into `m2` only).
- ✅ Keep `ExportedFrame: Sync` and `download(&self)` with zero breaking API
  change in `m1` by serializing per-surface `vaDeriveImage`/map/unmap/destroy
  with a `Mutex<()>` on `PooledSurface` (rejected: removing `Sync` or changing
  to `download(&mut self)`).

Work:

1. **`kodecs-nvenc` sync-failure GPU retirement, owner leaking, & decoder teardown safety (`kodecs-nvenc/src/cuda.rs:281-445,595-610`, `kodecs-nvenc/src/decode/hardware.rs:115-130,255-281`, `kodecs-nvenc/src/decode/state.rs`)**:
   - `Buffer::download` leaks host memory via `ManuallyDrop` when
     `cuStreamSynchronize` fails after `cuMemcpy2DAsync` succeeded, but
     `copy_from`, `upload`, `download`, and `Hardware::copy_out` do not keep
     the touched GPU memory or NVDEC output surface alive across a failed sync.
   - Note that `Buffer::retire()` (`cuda.rs:418`) alone is **not** sufficient:
     it only sets `retired = true`, and `Lease::drop` (`cuda.rs:601-606`)
     excludes retired `Memory` from the free list, which drops it and calls
     `Allocation::drop` -> `cuMemFree` mid-DMA. As `Encoder::end` does
     (`encode.rs:332-336`), retiring on sync failure must **both** mark the
     buffer retired (so caller reuse fails `check_usable()`) **and** leak the
     memory's owner (e.g., `mem::forget(self.share())`) so `cuMemFree` never
     runs while DMA may still access the allocation.
   - Apply retire-and-leak whenever `cuMemcpy2DAsync` succeeded and
     `cuStreamSynchronize` fails:
     - `Buffer::copy_from(&mut self, src: &Self)`: retire and leak both `self`
       and `src`.
     - `Buffer::upload(&mut self, nv12: &[u8])`: retire and leak `self`.
     - `Buffer::download(&self)`: retire and leak `self` in addition to leaking
       `host`.
     - `Hardware::copy_out`: retire and leak `buffer`, suppress `Mapped::drop`
       (`ManuallyDrop` / `mem::forget`) so `cuvidUnmapVideoFrame64` is not
       called mid-DMA, **and** mark/leak the `Hardware` decoder itself (e.g.,
       `mem::forget(hardware)` on `State::release` / `Decoder::drop`) so
       `Hardware::drop` (`hardware.rs:120-126`) never calls
       `cuvidDestroyDecoder` while a surface remains mapped mid-DMA.
   - Add mock-driver unit + Miri tests simulating `cuStreamSynchronize` failure
     after `cuMemcpy2DAsync` succeeds, asserting retirement, refusal of
     subsequent use, and skipped `cuMemFree` / `cuvidUnmapVideoFrame` /
     `cuvidDestroyDecoder` (register intentional retention-leak Miri tests
     alongside existing `-Zmiri-ignore-leaks` cases in `justfile`, or match its
     naming convention if
     [split-justfile-and-inputs](/quest/m1/split-justfile-and-inputs.md) has
     already landed).
2. **`kodecs-vaapi` per-surface `ExportedFrame::download` serialization (`kodecs-vaapi/src/decode.rs:143-155,344-346,1441`, `kodecs-vaapi/src/mock.rs:479-500`)**:
   - `ExportedFrame` is documented as `Sync` claiming libva serializes a
     surface ID internally (`decode.rs:143-146`), but VA-API's multithreading
     specification states that when multiple threads operate on the same VA-API
     objects, the application must synchronize those operations (and Intel
     `iHD` `DdiMedia_DeriveImage` / Mesa `vlVaDeriveImage` track per-surface
     derivation/mapping state).
   - Guard per-surface `read_back` (`Image::derive_from` / `Image::create_from`)
     in `ExportedFrame::download(&self)` with a `Mutex<()>` on `PooledSurface`
     so concurrent calls through `&ExportedFrame` serialize `vaDeriveImage` /
     `vaMapBuffer` / `vaUnmapBuffer` / `vaDestroyImage` on one `VASurfaceID`,
     and update `ExportedFrame`'s doc comment at `decode.rs:143-146` to state
     that this lock—not libva—serializes concurrent downloads on the same
     surface.
   - Instrument the mock driver (`kodecs-vaapi/src/mock.rs`) to track active
     derived images per `VASurfaceID` and fail/panic if two `vaDeriveImage`..
     `vaDestroyImage` spans overlap on the same surface, then add a
     multi-threaded test (with a hook/barrier while mapped) that fails without
     the `Mutex<()>` and passes with it (plus Miri coverage).
3. **Verify**: run `nix develop --command just ci` and `just miri` (plus
   `just nvidia` / `just vaapi` where hardware is available; note any GPU gap in
   the PR).

## Hosts

- linux - VA-API and Miri run on Linux

## Related

- [Fix NVDEC/NVENC concurrency segfault](/quest/m1/nvenc-nvdec-concurrency-segfault.md) - also edits `kodecs-nvenc/src/decode/hardware.rs`
- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - also edits `kodecs-vaapi/src/decode.rs` and `kodecs-nvenc/src/decode/state.rs`
- [Zero-alloc H.264 slice headers & VA-API single-scan](/quest/m1/h264-streaming-slice-header.md) - also edits `kodecs-vaapi/src/decode.rs`
- [Speed up Miri 6.5x and gate FFI crate changes on path-scoped Miri in quest.toml](/quest/m1/ffi-miri-gate.md) - also edits `justfile` `miri` recipe
- [Split justfile and inputs.txt, gate fetch-tests by crate, and discover fuzz targets dynamically](/quest/m1/split-justfile-and-inputs.md) - moves `miri` to `just/nightly.just` and replaces `leaky=(...)` with a naming filter
- [NVENC async ring & pinned CUDA staging](/quest/m2/hw-async-pipeline/nvenc.md) - must preserve sync-failure buffer/mapping/decoder leak invariants
- [VA-API async ring & pooled staging](/quest/m2/hw-async-pipeline/vaapi.md) - must preserve per-surface mapping serialization
