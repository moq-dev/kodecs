# [S] Move kodecs-aec suppressors off the stack, harden EchoStage::reset, and add reset/OOM tests

## Goal

Close the concrete stack-footprint, reset-completeness, and test-coverage gaps
left in `kodecs-aec` after `#1015` and `#1049`:
1. **`AudioProcessor` stack footprint (`kodecs-aec/src/dsp.rs:536-539, 632`)**:
   `AudioProcessor` still embeds `suppressors: [ns::Suppressor; 2]` (~10.2 KB)
   and `capture_banks: [api::Bank; 2]` (~3.1 KB) inline by value, and
   `AudioProcessor::reset()` runs `self.suppressors.fill(Suppressor::new())`
   (~5.1 KB stack temporary) even though `Suppressor` and `Band` are already
   heap-zeroable in `kodecs-aec/build.rs`.
2. **Incomplete `EchoStage::reset()` zeroing (`dsp.rs:583-589`)**:
   `EchoStage::reset` calls `bytemuck::fill_zeroes` on `renders`, `aligners`,
   and `paths` but skips `self.cancellers`, leaving reset completeness fragile
   if any field is later added to `Canceller` without updating `Canceller::init`.
3. **Unconditional stereo stack zeroing (`kodecs-aec/src/pipeline.rt:120`)**:
   `limit_frame` initializes `let mut silence = [0.0; 480];` (1,920 bytes) even
   on stereo frames where `right` is non-empty.
4. **Missing tests**: `kodecs-aec` has zero tests verifying
   `AudioProcessor::reset()` matches a fresh `AudioProcessor::new()` bit-for-bit
   and zero failing-allocator tests verifying `AudioProcessor::new()` returns
   `Error::OutOfMemory` cleanly.

Non-goals: Kalman/FFT SIMD optimization or `avx2 = "leaves"` (owned by
[aec-kalman-fft-and-simd](/quest/m2/physics-limits/aec-kalman-fft-and-simd.md));
or retiring `build.rs`'s `Zeroable` patch (blocked on upstream
[kixel-ai/snek#713](https://github.com/kixel-ai/snek/issues/713)).

## Plan

1. **Heap-allocate `suppressors` and harden `EchoStage::reset()` (`src/dsp.rs`)**:
   - Allocate `suppressors` (and `capture_banks` if large) via
     `bytemuck::try_zeroed_vec` / fallible `Box` initialization in
     `AudioProcessor::new` and reset them in place in `AudioProcessor::reset()`,
     eliminating the ~5.1 KB stack temporary and shrinking `size_of::<AudioProcessor>()`.
   - Call `bytemuck::fill_zeroes(&mut self.cancellers)` before
     `Canceller::init` in `EchoStage::reset()`.
2. **Skip unused `silence` zeroing in stereo `limit_frame` (`src/pipeline.rt:120`)**:
   - Avoid zeroing `[0.0; 480]` on stereo frames (e.g. only zero the slice
     needed on mono frames or split the mono/stereo call cleanly) while keeping
     `specs/Allows.antt` `("", no_more)`.
3. **Add reset-parity and failing-allocator OOM tests (`kodecs-aec/tests/out_of_memory.rs`, `src/dsp/test.rs`)**:
   - Verify `AudioProcessor::reset()` produces bit-identical output to a fresh
     `AudioProcessor::new()` after processing noisy/echo/double-talk audio
     (covering both mono and stereo, and constrained thread stack size).
   - Add a `GlobalAlloc` test failing each allocation in `AudioProcessor::new()`
     and confirming `Err(Error::OutOfMemory)` with zero aborts.
4. **Verification**:
   - Run `just rattle-prove` on Linux and commit refreshed `kodecs-aec/mir/`
     records.
   - Run `nix develop --command just ci`, `just miri kodecs-aec`,
     `just semver kodecs-aec`, and `just rattle-package kodecs-aec`.

## Hosts

- linux - run `just rattle-prove`, `just ci`, `just miri kodecs-aec`, `just semver kodecs-aec`, and `just rattle-package kodecs-aec`.

## Related

- [aec-kalman-fft-and-simd](/quest/m2/physics-limits/aec-kalman-fft-and-simd.md) - Kalman/FFT SIMD optimization on `kodecs-aec`
- [kixel-ai/snek#713](https://github.com/kixel-ai/snek/issues/713) - placement constructors to retire `kodecs-aec/build.rs`'s `Zeroable` patch
