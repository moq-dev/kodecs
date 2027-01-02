# [S] Vectorize kodecs-mediacodec NV12 upload and eliminate 10ms input-backpressure stalls

## Goal

Eliminate the scalar byte-by-byte `copy()` / `fill_nv12()` bottleneck in
`kodecs-mediacodec` (`kodecs-mediacodec/src/picture.rs:95-100, 165-177`) by
vectorizing I420→NV12 chroma interleaving and strided row copies, and eliminate
the up-to-10 ms backpressure stall in `kodecs-mediacodec/src/android.rs:118-142`
(where `dequeue_input(INPUT_POLL)` blocks up to 10 ms before draining outputs
that could free an input buffer), measuring on an Android device before
deciding whether a full `AMediaCodec_setAsyncNotifyCallback` rewrite via
`android/ffi.rs` (`ndk-sys`, API 28+) is justified.

Non-goals: dropping Android API 28 compatibility; introducing C-header build
dependencies; rewriting the synchronous dequeue loop into four async NDK
callbacks without a measured backpressure win; or weakening callback lifetime
fencing on error or `Drop`.

## Plan

1. **Vectorize `fill_nv12()` and `copy()` (`kodecs-mediacodec/src/picture.rs:95-177`)**:
   - Replace the scalar byte-by-byte `MaybeUninit<u8>` row copy loop with
     row-wise slice copies (`MaybeUninit::copy_from_slice` / safe chunked
     writes), and replace `fill_nv12()`'s scalar 2-byte UV interleave loop with
     SIMD interleaving (reusing `kodecs-yuv`'s proven `repack` / I420→NV12
     kernel or native Rattle `u8x16` interleave so 1080p60/4K30 mobile upload
     approaches memory bandwidth instead of scalar byte throughput).
   - Add a repeatable `swole` microbenchmark for `fill_nv12()` at 1080p and 4K
     reporting GB/s vs memcpy bandwidth.
2. **Fix the input-backpressure stall in `android.rs:118-142` (and measure before any async callback rewrite)**:
   - Note that `INPUT_POLL` (`10ms`) and `DRAIN_POLL` (`50ms`) are upper bounds
     on blocking `AMediaCodec_dequeue*` calls (they wake immediately when a
     buffer is ready), so the real stall is specifically when all input buffers
     are occupied until an output buffer is drained (forcing `dequeue_input` to
     wait the full 10 ms before `drain(Duration::ZERO)` runs).
   - First try non-blocking `dequeue_input(Duration::ZERO)` + interleaved
     output draining with a short wait, or benchmark `AMediaCodec_setAsyncNotifyCallback`
     (bound in `kodecs-mediacodec/src/android/ffi.rs` via `ndk-sys`, API 28+)
     on a real Android device under backpressure. Adopt the 4-callback async
     rewrite **only** if device measurements show a clear frame-time win over
     the simpler zero-stall drain loop, preserving strict callback fencing on
     every error path and `Drop`.
3. **Converge `kodecs-mediacodec` onto the shared hardware API convention (`0.x` break, `!`)**:
   - Per the 2027-01-02 orchestrator decision (recorded in
     [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md)):
     align to `submit` / `receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>>` /
     `flush`, `Encoded { timestamp: u64, keyframe: bool }`, `NonZeroU32`
     bitrate/dimensions, `FrameRate`, `keyframe: bool`, and
     `Range::{Limited, Full}`, with a compile-time API shape test.
4. **Verification**:
   - Verify NV12 conversion, backpressure handling, and teardown under
     `just miri kodecs-mediacodec`, `just ci`, and `aarch64-linux-android`
     cross-`clippy`.
   - Record ≥5 alternating gated A/B trials for 1080p/4K NV12 upload GB/s and
     Android device latency measurements (or note any hardware gap explicitly
     in PR `## Validation` per `AGENTS.md`).

## Hosts

- linux - run `aarch64-linux-android` cross-clippy, `just miri kodecs-mediacodec`, NV12 microbench, and `just ci`.

## Related

- [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md) - shared hardware video API convention across all 6 video crates
- [kodecs-mediacodec-core](/quest/m2/hw-portable-cores/kodecs-mediacodec-core.md) - extracts portable MediaCodec state/framing/picture logic into `.rt`
- [yuv-bandwidth-and-q26-simd](/quest/m2/physics-limits/yuv-bandwidth-and-q26-simd.md) - shared proven SIMD I420↔NV12 repack kernels
