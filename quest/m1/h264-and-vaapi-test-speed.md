# [S] Eliminate redundant work in H.264 conformance, H.264 rate-control, and VA-API tests

## Goal

Cut ~40–50 CPU-s of redundant execution across `kodecs-h264-harness`, `kodecs-h264`, and `kodecs-vaapi` by unpacking ITU conformance archives once instead of three times, dropping redundant 4× thread lockstep from rate-control sweeps, benchmarking `kodecs-vaapi` dev `opt-level` for its three `klaw` DPB models, and cleaning up three tiny zero-signal VA-API runtime tests — with zero loss of conformance, determinism, or hardware coverage.

Non-goals: shrinking the 99-stream ITU conformance set, reducing `klaw` DPB model depth, or removing any hardware/FFmpeg `#[ignore]` test.

## Plan

Decided 2026-12-24 (maintainer, `/quest-plan` test-pruning audit):

- ✅ Benchmark `kodecs-vaapi` dev `opt-level = 2/3` during implementation and adopt it only if total uncached `just test kodecs-vaapi` build+run wall time strictly decreases; otherwise keep `kodecs-vaapi` unoptimized and apply only the small `const`/formula cleanup (rejected: leaving `kodecs-vaapi` dev `opt-level` unmeasured).

Implementation:

1. **Unpack ITU archives once in `kodecs-h264-harness/tests/conformance.rs`** (71.20 CPU-s baseline across `kodecs` 7.38s + `packets` 6.56s + `reorder_hint` 3.65s):
   - Consolidate `kodecs` (lines 16–28), `packets` (lines 114–120), and `reorder_hint` (lines 122–139) so each of the 99 ITU zip archives (>1 GB total) is inflated and its reference YUV read **once** per test run.
   - Extend `Sets` (lines 34–108) or a shared per-archive runner inside `each(...)` to drive every available kernel set, `Kodecs::packets(7)`, and the true-depth `reorder`-hinted `Decoder` in lockstep against the same inflated bitstream and reference frames (keeping `layered` and `tampered` intact).
2. **Stop running 4 lockstep threaded encoders on every frame of `kodecs-h264/src/encode/test.rs` rate-control sweeps** (13.58s summed baseline across `rate_control_{still,pan,noise,cut}`):
   - `Encoders` (lines 58–90) runs 4 encoders in lockstep (1, 2, 3, and 8 threads) on every frame. Because `rows::most(width_mbs, height_mbs)` (`encode/rows.rs:19`) caps workers at `height.min(width.div_ceil(2))`, the `64×64` bitrate tests (`retunes_in_place`, `rejects_invalid_retunes_atomically`) only run up to 2 workers; only the `160×96` (`10×6` MBs → up to 5 workers) `rate_control` sweeps exercise bitrate control, the threaded `complexity` pass, and the overrun-and-retry abort path (`encode/mod.rs:310-336`) across 3–5 workers.
   - Keep `Encoders` (1, 2, 3, 8 threads) on one `160×96` constant-bitrate 1 fps sweep (e.g., `cut` at 100 kbps / 1 fps, which triggers overrun-and-retry across up to 5 workers), and run the remaining 35 `(clip, mode, bitrate)` sweeps in `rate_control` (lines 594–686) with a single-threaded `Encoder` (while keeping `Encoders` on `decodes_to_the_reconstruction`, `requested_keys_and_predictions`, `skip_and_pan`, `retunes_in_place`, and `rejects_invalid_retunes_atomically`), cutting ~73% of the 8,640 rate-control encodes (~9–10 CPU-s) with zero loss of multi-worker bitrate or overrun-and-retry determinism coverage.
3. **`kodecs-vaapi` DPB model `opt-level` benchmark and tiny cleanup**:
   - Measure uncached `just test kodecs-vaapi` (build + run) with `kodecs-vaapi.opt-level = 2` and `3` in `Cargo.toml` against the current unoptimized baseline (3 `klaw` DPB models take 4.13s wall / 8.20 CPU-s: `codec/h264/dpb/model.rs:405-455` and `codec/h265/dpb/model.rs:355-369`). Keep the `opt-level` entry **only** if total uncached build+run wall time strictly decreases; otherwise revert `Cargo.toml` and record the measurement in PR `## Validation`.
   - Convert `kodecs-vaapi/src/decode.rs:2715-2723` (`an_exported_frame_is_send_and_sync`) and `kodecs-vaapi/src/display/test.rs:41-46` (`a_display_stays_unwind_safe`) from runtime `#[test]` functions into compile-time `const _: () = ...;` assertions.
   - Delete `kodecs-vaapi/src/encode/test.rs:7-10` (`a_coded_buffer_holds_three_bytes_per_macroblock_pixel_and_headers`, which mirrors the 1-line formula verbatim; real sizing and overflow are covered by `a_noise_keyframe_at_a_low_qp_decodes_whole` and `a_size_past_usize_or_u32_is_refused`).
4. Verify with `nix develop --command just ci` and report before/after test count, CPU time, and uncached `just test` wall time in PR `## Validation`.
