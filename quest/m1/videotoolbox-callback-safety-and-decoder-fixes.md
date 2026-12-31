# [M] Fix kodecs-videotoolbox callback UB, PixelBuffer::import soundness, and decoder bugs

## Goal

Fix all verified FFI soundness and decoder state bugs in `kodecs-videotoolbox`
ahead of first publish (`0.1.0` is unpublished): eliminate `Box<Sink>` aliasing
UB in `Encoder`, guard `extern "C-unwind"` VideoToolbox callbacks with
`catch_unwind`, move `Decoder`'s callback slot off the stack, make
`PixelBuffer::import` `unsafe fn` (and document the same immutability contract
on `buffer()`), fix decoder frame-drop / reorder / parameter-set / framing
bugs, replace hand-rolled `pps_id` parsing with `kodecs-h264`/`kodecs-h265`,
and add a fuzz target for `framing.rs`.

Non-goals: publishing `kodecs-videotoolbox` to crates.io; adding macOS CI
runners (owned by
[ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md)).

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix `kodecs-videotoolbox`'s FFI soundness bugs and make
  `PixelBuffer::import` `unsafe fn` now while `0.1.0` is unpublished
  (`release = false`) so safe code cannot cause a data race on an imported
  `CVPixelBuffer` (rejected: keeping `PixelBuffer::import` safe with a prose
  immutability note).

1. **Fix FFI callback soundness in `apple/encode.rs` and `apple/decode.rs`**:
   - **No unwinding across Apple C/ObjC frames (`apple/encode.rs:265-282`, `apple/decode.rs:195-217`)**:
     wrap both `unsafe extern "C-unwind" fn output` bodies in
     `std::panic::catch_unwind` (recording an error or calling
     `std::process::abort()` on panic) so an OOM or unexpected panic never
     unwinds across VideoToolbox / GCD frames.
   - **Fix `Box<Sink>` aliasing UB (`apple/encode.rs:55-82, 148-156`)**:
     `Encoder::new` passes `&*sink` as `outputCallbackRefCon` and then moves
     `Box<Sink>` into `Session` -> `Encoder`, invalidating the raw pointer
     under Stacked/Tree Borrows while VideoToolbox's worker thread reads it.
     Store `NonNull<Sink>` (`Box::into_raw`, freed in `Session::drop` *after*
     `self.raw.invalidate()`) or `Arc<Sink>`.
   - **Harden `Decoder` callback state (`apple/decode.rs:124-127, 173-217`)**:
     replace the stack-local `Slot` passed as `sourceFrameRefCon` with a
     session-owned heap `Sink` (freed after `wait_for_asynchronous_frames()` +
     `invalidate()`), pass `infoFlagsOut` to verify synchronous completion,
     and null-check `source` before dereferencing.
   - **Make `PixelBuffer::import` `unsafe fn` (`apple/pixel.rs:24-35`)**:
     `PixelBuffer` is `Send + Sync` and `to_nv12` copies from it under a read
     lock; concurrent mutation by the caller is UB. Mark `import` `unsafe fn`
     with a clear `# Safety` contract and state the matching immutability
     contract on `buffer()`.
2. **Fix decoder state and framing bugs**:
   - **Never drop already-decoded frames on error (`apple/decode.rs:70-101`)**:
     do not drain `self.order` via `restart_if_earlier` before `Session::new`
     and `session.submit` succeed, and do not mutate `self.parameters` before
     validating the new SPS.
   - **Fix `Order::restart_if_earlier` when `self.last` is `None` (`order.rs:33-40`)**:
     detect timeline resets even when fewer than `depth` pictures were decoded
     in sequence 1 so old held pictures are not interleaved with the new
     sequence and `rasl.skips` observes `restart = true`.
   - **Enforce 8-bit 4:2:0 on H.264 malformed-VUI fallback (`framing.rs:212-235`)**:
     ensure `ParameterSets::sequence` rejects 10-bit or non-4:2:0 H.264
     streams even when falling back to `SpsMetadata::parse` (extending
     `kodecs-h264::SpsMetadata` if needed).
   - **Preserve Annex B AUD ordering on keyframe header prepend (`framing.rs:464-474`)**:
     insert parameter sets *after* any leading AUD NAL unit (H.264 7.4.1.2.3 /
     H.265 7.4.2.4.4).
   - **Delete hand-rolled `pps_id` Exp-Golomb parser (`framing.rs:102-121`)**:
     use `kodecs-h264`/`kodecs-h265` (already dependencies).
3. **Add unit tests and a fuzz target**:
   - Add portable unit tests for `Order` early timeline reset, AUD ordering,
     and 10-bit/4:2:2 malformed-VUI rejection.
   - Add a `kodecs-videotoolbox` fuzz target covering `framing.rs`
     (`AccessUnit::parse`, `EncodedFrame::from_sample`, `ParameterSets`,
     `Order`), wired into `.github/fuzz-targets.sh`, and add portable Miri
     coverage.
4. **Verification**:
   - Run `nix develop --command just ci` on Linux and run `cargo test` (plus
     ignored Apple Silicon hardware round-trips if on Apple Silicon macOS).

## Hosts

- macos - compile and test `kodecs-videotoolbox/src/apple/*` (including Apple Silicon hardware round-trips if available).
- linux - run `just ci` and fuzz/Miri checks for portable modules.

## Related

- [ci-platform-cross-checks-and-invariants](/quest/m1/ci-platform-cross-checks-and-invariants.md) - adds Apple cross-check and Nightly macOS job
