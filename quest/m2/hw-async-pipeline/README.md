# Async hardware pipelines and pooled staging for VA-API and NVENC

## Goal

Replace lockstep 0-depth synchronous GPU encode/decode calls and per-frame
staging allocations in `kodecs-vaapi` and `kodecs-nvenc` with a uniform
`submit`/`receive`/`flush` async ring API, shared-owned GPU input recycling
(`Arc<DmaBuf>` / `Arc<cuda::Buffer>`), and pooled CPU↔GPU staging
buffers—delivering 2–4× pipelined 4K/multi-stream throughput while keeping
`queue_depth = 1` as the low-latency default.

## Plan

Both crates expose the same breaking `submit`/`receive(&mut Vec<u8>)`/`flush`
ring contract (default `queue_depth = 1`, `Arc`-shared GPU inputs returned on
completion so both single encoders and multi-rung bitrate ladders stay
zero-copy, pooled staging) so downstream `moq-video`
([moq-dev/moq#13809](https://github.com/moq-dev/moq/issues/13809)) drives
VA-API and NVENC identically. Each crate lands independently and verifies on
its own hardware host without waiting on nightly GPU CI runners.
