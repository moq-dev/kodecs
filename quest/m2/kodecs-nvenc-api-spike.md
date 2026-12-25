# [M] Spike: Tighten kodecs-nvenc configs and consume cuda::Buffer on Ended

## Goal

Implement as a breaking spike and evaluate while and after implementing whether removing unconditionally-refused `decode::Config::{chroma, bit_depth}`, tightening `encode::Config` with `NonZeroU32`/validated types, and changing `Encoder::encode` to take and return `cuda::Buffer` by value makes invalid configs and encoder-`Ended` zombie GPU buffers unrepresentable in `kodecs-nvenc`.

Build the full breaking change in a draft PR (no compatibility shims), verify against `moq-video` via an untracked `[patch.crates-io]` override (never committed) plus `just ci`, `just miri`, and `just nvidia` (on hardware where available, noting any GPU gap in the PR), report the real before/after diff (net LOC delta, bug classes eliminated, and any friction discovered), and pause at a `Maintainer:` decision under PR `## Waiting` before merging (`!`) or dropping (never auto-merge).

Non-goals: privatizing `sys`/`cuvid` and allowlist-trimming bindings (owned by [kodecs-nvenc-private-allowlist-bindings](/quest/m2/kodecs-nvenc-private-allowlist-bindings.md)), fixing [moq-dev/kodecs#484](https://github.com/moq-dev/kodecs/issues/484) (NVDEC cropped edges), fixing [moq-dev/kodecs#493](https://github.com/moq-dev/kodecs/issues/493) (NVDEC/NVENC concurrency segfault), or adding `cuvidGetDecodeStatus`.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` API audit):

- ✅ Run as a breaking spike and evaluate the implemented shape + `moq-video` diff before merging or dropping (rejected: dropping; keeping compatibility shims).
- ✅ Take `cuda::Buffer` by value in `Encoder::encode` and return it on `Ok` and recoverable errors while consuming/retiring it internally on `encode::Error::Ended`, because `moq-video/src/encode/backend/nvenc.rs:251-265` already `.take()`s its single owned `target` before `encode` and drops it on failure (rejected: keeping `&cuda::Buffer` and runtime `is_retired()` checks).

Changes to build and evaluate:

1. **Delete unconditionally-refused decoder config fields** (`kodecs-nvenc/src/decode.rs`, `kodecs-nvenc/src/decode/caps.rs:22-29`):
   - Remove `decode::Config::{chroma, bit_depth}` and `decode::Chroma` (which always returned `Error::Unsupported` unless `Chroma::Yuv420` + `8`), documenting that `decode::Decoder` outputs 8-bit 4:2:0 NV12.
2. **Tighten `encode::Config` types** (`kodecs-nvenc/src/encode/config.rs`):
   - Use `NonZeroU32` (and validated `Framerate` / `Rate` / `Qp` / `Size` or structured builders where helpful) so zero dimensions, zero framerate numerator/denominator, zero bitrates, and out-of-range quality levels fail earlier or cannot be constructed.
3. **Consume `cuda::Buffer` on `Encoder::encode` `Ended` while keeping `is_retired()` checks for sync failures** (`kodecs-nvenc/src/cuda.rs`, `kodecs-nvenc/src/encode/session.rs`):
   - Change `Encoder::encode(&mut self, input: cuda::Buffer, force: Force) -> Result<(Encoded, cuda::Buffer), EncodeReturnedError>` (or `encode::Error` carrying `buffer: Option<cuda::Buffer>` on non-`Ended` errors, and consuming/leaking `input` inside `Encoder` on `Ended` so `Encoder::encode` never hands back a newly retired `Buffer`).
   - Keep `Memory::is_retired()` / `Buffer::is_retired()` and runtime `check_usable()` retirement checks on **every** buffer operation—including `copy_from`, `upload`, `download`, and by-value `Encoder::encode` on entry (before registration/submission): [GPU FFI soundness](/quest/m1/gpu-ffi-dma-and-surface-soundness.md) retires and leaks buffers whose `cuStreamSynchronize` fails after `cuMemcpy2DAsync` succeeds while the caller still owns the `Buffer`, so without the entry check in `encode`, a caller whose `download`/`upload`/`copy_from` failed could submit that retired `Buffer` by value into `Encoder::encode` while the earlier DMA is still in flight.
4. **Verify & evaluate**:
   - Update unit tests, mock-driver tests, and `just nvidia` tests; run `nix develop --command just ci`, `just miri`, and `just nvidia` on `nixos` (RTX 3070 Ti) when available.
   - Port `moq-video` (`encode/backend/nvenc.rs`, `decode/backend/nvdec.rs`, `frame/cuda.rs`) locally via an untracked `[patch.crates-io]` override to verify ergonomics (especially whether `cuda::Target` wrapping `cuda::Buffer` moves cleanly in and out of `encode()`).
   - Report in the draft PR: net LOC delta (`kodecs-nvenc` + `moq-video`), before/after call-site diffs, bug classes eliminated, and any friction (e.g., error-type ergonomics with `?` when returning `Buffer` on recoverable errors), then pause under PR `## Waiting` with a `Maintainer:` keep/revise/drop decision.

## Hosts

- linux - `just nvidia` needs an NVIDIA GPU

## Related

- [Privatize kodecs-nvenc sys and cuvid bindings and allowlist used symbols](/quest/m2/kodecs-nvenc-private-allowlist-bindings.md) - complementary binding privatization and trimming
- [#484](https://github.com/moq-dev/kodecs/issues/484) - separate NVDEC crop bug that can share a breaking release if timed together
