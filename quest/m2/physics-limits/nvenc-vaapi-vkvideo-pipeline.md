# [M] Eliminate Linux GPU driver pipeline caps and per-frame event/sync overhead (nvenc, vaapi, vkvideo)

## Goal

Remove concrete pipeline caps and per-frame driver overhead across the three
Linux GPU codec crates (`kodecs-nvenc`, `kodecs-vaapi`, `kodecs-vkvideo`):
1. **`kodecs-nvenc`**: pool CUDA `Event`s per decode queue slot instead of
   calling `Event::new()` on every decoded frame (`decode/hardware.rs:315`),
   and benchmark pipelined default `queue_depth` vs the current 1-frame bubble
   (`decode.rs:133`, `encode/config.rs:431`).
2. **`kodecs-vkvideo`**: lift the hardcoded `pub const MAX_IN_FLIGHT: usize = 2`
   cap (`kodecs-vkvideo/src/encoder.rs:61`) to a configurable pipeline depth
   benchmarked through the existing pipelined `submit_nv12` / `receive` API on
   real Mesa Vulkan Video hardware.
3. **`kodecs-vaapi`**: benchmark pipelined default `queue_depth` vs `1`
   (`encode.rs:216`) and evaluate whether DMA-BUF `sync_file` fence export on
   `receive_exported()` (`decode.rs:730`) can avoid CPU `vaSyncSurface` stalls
   while preserving VA-API decode-error reporting and ambiguous-surface
   retirement (`Target::sync`, `decode.rs:1421`).

Non-goals: moving `kodecs-nvenc`'s deliberate process-global `CAPS` cache
(`decode/caps.rs` — `cuda::open` returns a fresh `Arc<CudaContext>` per call so
per-device caching would repeat millisecond driver queries); altering
`kodecs-vkvideo`'s documented synchronous `encode_nv12` convenience wrapper
(`submit_nv12` already pipelines per-`Job` staging buffers); introducing
C-header build dependencies; or weakening error/Drop GPU fencing.

## Plan

1. **Pool CUDA `Event`s & benchmark `kodecs-nvenc` pipeline depth (`decode/hardware.rs`, `decode.rs`, `encode/config.rs`)**:
   - Pre-allocate and recycle CUDA `Event` handles per decode queue slot
     instead of creating/destroying an `Event` on every frame at
     `decode/hardware.rs:315`.
   - Benchmark GPU encode & decode throughput on NVIDIA hardware (`just nvidia`)
     across `queue_depth = 1, 2, 4` and choose the measured sweet-spot default
     (documenting latency vs throughput tradeoff; break `0.x` cleanly if
     needed).
2. **Lift `kodecs-vkvideo` `MAX_IN_FLIGHT = 2` cap (`encoder.rs:61`)**:
   - Replace the hardcoded `MAX_IN_FLIGHT = 2` constant with a caller-
     configurable queue depth (bounded only by driver/memory limits, not a
     constant of 2) exercised through the existing pipelined `submit_nv12` +
     `receive` path (which already owns a per-`Job` staging buffer at
     `encoder.rs:347-354`).
   - Benchmark 1080p/4K encode fps on real Vulkan Video hardware (`just vkvideo`)
     across queue depths `1, 2, 3, 4`.
3. **Evaluate `kodecs-vaapi` pipelined default depth & error-preserving DMA-BUF fences (`encode.rs:216`, `decode.rs:730, 1421`)**:
   - Benchmark Intel/AMD VA-API encode & decode fps (`just vaapi`) across
     `queue_depth = 1, 2, 4`.
   - Evaluate whether `receive_exported()` can export a DMA-BUF `sync_file`
     fence without blocking on `vaSyncSurface` **only** if VA-API decode error
     status reporting and ambiguous-surface retirement (`Target::sync`,
     `decode.rs:1421`) are strictly preserved (never returning an unchecked
     corrupt DMA-BUF or silently reusing a failed surface); if VA-API offers
     no non-blocking decode-error query, keep `handle.sync()` and record that
     constraint in PR `## Validation`.
4. **Converge `kodecs-nvenc`, `kodecs-vaapi`, and `kodecs-vkvideo` encode onto the shared hardware API convention (`0.x` break, `!`)**:
   - Per the 2027-01-02 orchestrator decision (recorded in
     [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md)):
     - Flow: `submit` / `receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>>` / `flush`
       (avoiding mandatory per-frame `Bytes` allocations on `nvenc`/`vaapi`).
     - `Encoded`: carries `timestamp: u64` and `keyframe: bool` (plus `input`
       where returned for buffer reuse — bringing `timestamp: u64` to
       `kodecs-vaapi` and `kodecs-nvenc`!).
     - Shared parameter types: `NonZeroU32` bitrate (changing `kodecs-vkvideo`
       from `NonZeroU64`) and dimensions, `FrameRate` (replacing `nvenc`'s
       `Framerate` and `vaapi`'s `u32` fps), `keyframe: bool` (retiring `nvenc`'s
       `Force` enum), and `Range::{Limited, Full}`.
   - Add a compile-time API shape test in each crate so signatures cannot drift.
5. **Verification**:
   - Run `just miri kodecs-nvenc`, `just miri kodecs-vaapi`,
     `just miri kodecs-vkvideo`, `just sanitize`, and `just ci`.
   - Run `just nvidia`, `just vaapi`, and `just vkvideo` on hosts with the
     corresponding GPUs, recording before/after hardware fps and frame-time
     tables in PR `## Validation` (noting any unavailable GPU tier explicitly
     per `AGENTS.md`).

## Hosts

- linux - run `just miri`, `just sanitize`, `just ci`, and live GPU benchmarks (`just nvidia`, `just vaapi`, `just vkvideo` on GPU hosts).

## Related

- [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md) - shared hardware video API convention across all 6 video crates
- [kodecs-nvenc-core](/quest/m2/hw-portable-cores/kodecs-nvenc-core.md) - portable NVENC/NVDEC Rattle core
- [kodecs-vaapi-core](/quest/m2/hw-portable-cores/kodecs-vaapi-core.md) - portable VA-API Rattle core
- [kodecs-vkvideo-core](/quest/m2/hw-portable-cores/kodecs-vkvideo-core.md) - portable Vulkan Video Rattle core
