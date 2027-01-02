# [S] Pipeline kodecs-videotoolbox async hardware encode/decode and stream Annex B validation

## Goal

Remove the per-frame synchronous hardware pipeline drains in
`kodecs-videotoolbox` — `VTCompressionSessionCompleteFrames(kCMTimeInvalid)`
called on every single `encode()` (`kodecs-videotoolbox/src/apple/encode.rs:224-228`)
and `VTDecompressionSessionWaitForAsynchronousFrames()` called on every single
`submit()` (`kodecs-videotoolbox/src/apple/decode.rs:141-145`) — moving to an
async pipelined `submit`/`receive` + `flush` design (matching `kodecs-vaapi`,
`kodecs-nvenc`, and `kodecs-mediacodec`) that keeps Apple Silicon's hardware
video engines saturated instead of bubbling to 0 in-flight frames every frame,
and stream Annex B validation without intermediate slice vectors (closing
[#1035](https://github.com/moq-dev/kodecs/issues/1035)).

Non-goals: keeping a synchronous draining compat shim alongside the pipelined
API (`VISION.md`: break `0.x` cleanly via a `0.2.0` bump); or weakening
callback lifetime fencing on error or `Drop`.

## Plan

Decided 2027-01-01 (orchestrator, `/quest-plan` root-causes & physics-limits audit):

- ✅ **Break `kodecs-videotoolbox` cleanly to pipelined `submit`/`receive` +
  `flush` in `0.2.0` with no synchronous draining shim** — keeping a 1-in-1-out
  draining convenience method preserves the exact GPU-bubble footgun this quest
  eliminates, whereas `submit` + `flush` + `receive` already serves 1-frame
  callers with one uniform API matching `kodecs-mediacodec`/`kodecs-vaapi`/
  `kodecs-nvenc` and `VISION.md`'s `0.x` break policy (rejected: keeping a
  synchronous `encode`/`decode` shim beside `submit`/`receive`; making pipeline
  depth opt-in with default 1).

1. **Measure the synchronous drain penalty on Apple Silicon hardware**:
   - Benchmark 1080p and 4K H.264/H.265 hardware encode and decode fps and
     per-frame latency on ARM64 macOS before editing, and compare against the
     Apple Media Engine throughput ceiling with `N` in-flight frames.
2. **Replace per-frame synchronous drains with pipelined `submit`/`receive` + `flush` (`apple/encode.rs`, `apple/decode.rs`)**:
   - **Encode (`apple/encode.rs:200-240`)**: remove
     `VTCompressionSessionCompleteFrames(kCMTimeInvalid)` from submission;
     enqueue encoded outputs from the VideoToolbox callback into a bounded
     thread-safe output queue (preserving `Drop`/error fencing via
     `complete_frames(kCMTimeInvalid)` + `invalidate()` strictly on `flush()`
     and `Drop`), and expose non-blocking `receive()` + blocking `flush()`.
   - **In-flight keyframe request tracking (`apple/encode.rs:203-238`)**:
     replace the single sticky `self.pending` boolean (which would force an
     IDR burst on every subsequent submitted frame while the first requested
     keyframe is still in flight!) with explicit in-flight keyframe tracking by
     submission PTS/index (matching `kodecs-mediacodec`'s keyframe state
     machine), re-requesting a keyframe only if the matching completed output
     frame was not a keyframe. Add a unit/hardware regression test submitting
     4 pipelined frames with `keyframe = true` on frame 0 and verifying only
     frame 0 is forced to an IDR.
   - **Decode (`apple/decode.rs:125-160`)**: enable real asynchronous decode
     (`VTDecodeFrameFlags::_EnableAsynchronousDecompression`) without calling
     `VTDecompressionSessionWaitForAsynchronousFrames()` on every frame; fence
     all outstanding callbacks strictly on `flush()` and `Drop`.
   - Maintain a bounded configurable pipeline depth (defaulting to a measured
     sweet spot such as 2–4 frames instead of 1) and verify zero callback
     use-after-free or surface leaks under Miri (portable callback queue) and
     Apple Silicon hardware stress tests.
   - Break `0.1.0 -> 0.2.0` cleanly with a `!` commit message and zero compat
     shims, adopting the converged hardware video API convention recorded in
     [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md):
     - `submit` / `receive(&mut self, out: &mut Vec<u8>) -> Result<Option<Encoded>>` /
       `flush` (with `Encoded { timestamp: u64, keyframe: bool }`),
     - `NonZeroU32` bitrate and dimensions, `FrameRate`, `keyframe: bool`, and
       `Range::{Limited, Full}` (renaming `Range::Video` to `Range::Limited`),
     - plus a compile-time API shape test in `kodecs-videotoolbox/tests/` so
       the hardware crates cannot drift apart again.
3. **Stream Annex B unit validation without intermediate Vec allocations (`#1035`, `framing.rs` / `.rt`)**:
   - Stop collecting all NAL slices into an intermediate `Vec<&[u8]>` (and
     intermediate `Vec<Nalu>` for H.265) before checking the first unit in
     `AccessUnit::parse`.
   - Validate and process units incrementally as they arrive, failing
     immediately on the first damaged unit while preserving leading-zero,
     trailing-padding, and skipped-H.265-header checks, and add a regression
     test with many small units and an invalid first unit.
4. **Verification**:
   - Run `nix develop --command just videotoolbox -- --include-ignored` on
     ARM64 macOS, recording before/after hardware encode & decode fps and
     latency in PR `## Validation`.
   - Run `nix develop --command just ci`, `just miri kodecs-videotoolbox` (on
     Linux), and `just rattle-package kodecs-videotoolbox` (if Rattle core
     changed).

## Hosts

- macos - run live Apple Silicon VideoToolbox hardware encode/decode benchmarks and `--include-ignored` tests.
- aarch64 - measure Apple Media Engine throughput before/after pipelining.
- linux - run `just miri kodecs-videotoolbox` and `just ci`.

## Closes

- [#1035](https://github.com/moq-dev/kodecs/issues/1035)

## Related

- [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md) - shared hardware video API convention across all 6 video crates
- [#1012](https://github.com/moq-dev/kodecs/issues/1012) - shared strict H.265 Annex B iterator in `kodecs-h265`
