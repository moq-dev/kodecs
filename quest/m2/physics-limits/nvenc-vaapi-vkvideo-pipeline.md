# [S] Eliminate kodecs-nvenc pipeline bubble and per-frame CUDA event overhead

## Goal

Remove concrete pipeline caps and per-frame driver overhead in `kodecs-nvenc`
(the `kodecs-vaapi` and `kodecs-vkvideo` steps landed in PR #1085):
- **`kodecs-nvenc`**: pool CUDA `Event`s per decode queue slot instead of
  calling `Event::new()` on every decoded frame (`decode/hardware.rs:315`),
  and benchmark pipelined default `queue_depth` vs the current 1-frame bubble
  (`decode.rs:133`, `encode/config.rs:431`).

Non-goals: moving `kodecs-nvenc`'s deliberate process-global `CAPS` cache
(`decode/caps.rs` — `cuda::open` returns a fresh `Arc<CudaContext>` per call so
per-device caching would repeat millisecond driver queries); introducing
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
2. **Verification**:
   - Run `just miri kodecs-nvenc`, `just sanitize`, and `just ci`.
   - Run `just nvidia` on a host with an NVIDIA GPU, recording before/after
     hardware fps and frame-time tables in PR `## Validation`.

## Hosts

- linux - run `just miri`, `just sanitize`, `just ci`, and live GPU benchmarks (`just nvidia` on an NVIDIA GPU host).
