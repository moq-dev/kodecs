# [M] Fix NVDEC/NVENC concurrency segfault

## Goal

Threads can decode through NVDEC beside open NVENC encoders without crashing,
proven by the issue's concurrency test on a real NVIDIA GPU.

## Plan

Safe Rust currently segfaults intermittently (1–2 in 3 runs) when multiple
threads decode through NVDEC while NVENC encoders are open, hitting transcoding
workloads (`moq-video` decodes and encodes in one process).

`Hardware::drop` (`kodecs-nvenc/src/decode/hardware.rs:120`) destroys the
decoder with no lock and no wait, and `Parser::drop`
(`kodecs-nvenc/src/decode.rs:382`) destroys the parser first with no lock and no
wait. `cuvidCtxLock` and `vidLock` exist only in the generated `sys` bindings
(`kodecs-nvenc/src/sys/headers/cuviddec.h:212`, `:1151-1163`) and are not loaded
in `kodecs-nvenc/src/cuvid.rs`.

Establish the root cause before choosing a guard — a process-wide lock could
serialize all streams unnecessarily. Reproduce the crash on a real NVIDIA GPU to
measure a baseline failure rate, then test one variable at a time:

- serialize teardown (`cuvidDestroyVideoParser` and `cuvidDestroyDecoder`),
- wait for pending decode work to finish before destroying the decoder,
- wire NVIDIA's `cuvidCtxLock` / `vidLock`, and
- test on a newer NVIDIA driver.

Keep the narrowest guard that eliminates the crash across a repeat count
grounded in the observed baseline failure rate, and add the concurrency test as
an `#[ignore = "requires an NVIDIA GPU with NVDEC, NVENC, and its driver"]`
regression test in `kodecs-nvenc/tests/nvdec.rs`.

## Hosts

- linux - `kodecs-nvenc` loads the NVIDIA driver only on Linux
- x86_64 - requires a real NVIDIA GPU (e.g., RTX 3070 Ti on `nixos`)

## Closes

- [#493](https://github.com/moq-dev/kodecs/issues/493)

## Related

- [Fix kodecs-nvenc sync-failure DMA lifetime and kodecs-vaapi concurrent surface download](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) - also edits `kodecs-nvenc/src/decode/hardware.rs`; preserve sync-failure `Hardware` leak invariants on teardown
- [Bound hardware decoder allocations and fail loud on missing references](/quest/m1/hw-decode-bounds-and-missing-refs.md) - sibling NVDEC bounds in `kodecs-nvenc/src/decode/state.rs`
- [Nightly NVIDIA](/quest/m1/nightly-nvidia.md) - hardware test coverage
