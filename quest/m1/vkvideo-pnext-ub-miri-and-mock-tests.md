# [M] Fix kodecs-vkvideo p_next aliasing UB, add Miri gate and offline mock tests

## Goal

Fix memory-safety and panic bugs in `kodecs-vkvideo` (`#932`) ahead of first
publish—eliminating the aliasing UB / dangling `p_next` mutation through
`&VideoProfileInfoKHR` in `Session::query`, fixing `Buffer::map` uninitialized
slice assumptions and 32-bit size truncation, fixing unchecked driver-capability
arithmetic and DMA-BUF FD offset mutation—and add `[tests.miri-vkvideo]`,
offline mock-Vulkan lifecycle tests, and a fuzz target.

Non-goals: adding a Vulkan Video decoder or a dedicated GPU CI runner workflow.

## Plan

Decided 2026-12-31 (orchestrator, `/quest-plan` bug hunt):

- ✅ Fix `kodecs-vkvideo`'s `p_next` aliasing UB, panics, and missing
  Miri/mock/fuzz verification in `m1` before `kodecs-vkvideo` leaves
  `release = false` (rejected: publishing `kodecs-vkvideo` with zero Miri
  gating and zero offline lifecycle tests).

1. **Fix aliasing UB & dangling `p_next` pointer in `Session::query` (`kodecs-vkvideo/src/session.rs:389-400`, `kodecs-vkvideo/src/codec.rs:138-156`)**:
   - `codec::profile` builds `base -> h264/h265_profile -> usage -> null` on
     its stack and yields `&vk::VideoProfileInfoKHR<'_>`. `Session::query`
     copies `let mut profile = *profile` and calls `.push_next(&mut
     feedback).push_next(&mut profile)`, causing `ash`'s `push_next` to write
     `usage.p_next = &mut feedback` through a raw pointer derived from the
     shared `&VideoProfileInfoKHR` and leaving `usage.p_next` dangling when
     the closure returns.
   - Refactor `codec::profile` (or add a dedicated chain builder) so `usage`
     and `feedback` are chained mutably without writing through a shared
     reference or leaving any dangling `p_next` pointer.
2. **Harden `Buffer::map` (`kodecs-vkvideo/src/resources.rs:256-271`)**:
   - Validate `isize::try_from(self.size)` before creating slices (preventing
     32-bit truncation/UB).
   - Expose `&mut [MaybeUninit<u8>]` for staging writes and a bounded
     initialized-subrange reader for GPU bitstream `[offset..offset+size]`
     instead of materializing `&mut [u8]` over the entire uninitialized
     `vkAllocateMemory` buffer.
3. **Fix capability panics, DMA-BUF FD seek, and cleanup bugs**:
   - `kodecs-vkvideo/src/codec.rs:235-244`: validate `log2_min_tb < log2_ctb`
     (returning `Err(unsupported(...))`) before `let deepest = log2_ctb -
     log2_min_tb`, and ensure `log2_min_cb <= log2_ctb`.
   - `kodecs-vkvideo/src/session.rs:88-90`: use `checked_next_multiple_of(16)`
     for granularity alignment instead of unchecked `next_multiple_of(16)`.
   - `kodecs-vkvideo/src/import.rs:403-410`: restore `SeekFrom::Start(0)`
     after `seek(SeekFrom::End(0))` in `dma_buf_size` (matching
     `kodecs-vaapi/src/dmabuf.rs:444-461`) so the producer's shared FD offset
     is not left at EOF.
   - `kodecs-vkvideo/src/encoder.rs:372-378`: assign `self.external` only
     after recording/submission succeeds (or clear on error) so setup errors
     do not pin `Arc<Import>`.
   - `kodecs-vkvideo/src/import.rs:114-126`: document the `DmaBuf::planes`
     (`offset`/`stride`) precondition in `unsafe fn Device::import`'s `# Safety`
     section.
4. **Add Miri gate, offline mock tests, and fuzz target**:
   - Add `[tests.miri-vkvideo]` in `quest.toml` and wire `kodecs-vkvideo` into
     `just miri` (`just/gate.just`) so the `std_video!` pointer tests and new
     mock tests run under Miri on every change.
   - Add a minimal offline mock/test layer covering `Session::query` `p_next`
     chaining (verified under Miri), `Encoder`/`Job` partial submission
     (`Phase::Filled`), `QueueFull`, `Failed` poisoning, and `ImportedImage`
     acquire/release/timeline state transitions.
   - Add a `kodecs-vkvideo` fuzz target (parameter-set rewriting and NV12
     layout validation, wired into `.github/fuzz-targets.sh`).
5. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-vkvideo`, and
     `just vkvideo` on a Vulkan Video host if available (noting any hardware
     gap in the PR per `AGENTS.md`).

## Hosts

- linux - run `just ci` and `just miri kodecs-vkvideo` (plus `just vkvideo` if a Vulkan Video GPU is available).
