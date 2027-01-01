# [S] Bound kodecs-vkvideo bitstream size, gate H.265 transform depths, and benchmark staging copy

## Goal

Close three post-`#932`/`#964` gaps in `kodecs-vkvideo`: reject driver-reported
`min_bitstream_buffer_size_alignment` values whose rounded `bitstream_size`
exceeds the host's addressable `isize::MAX` slice limit at session creation
(`session.rs:139`), fail loud (or verify) on unverified non-AMD vendors instead
of risking silent H.265 corruption from hardcoded RADV transform depths
(`codec.rs:249-256`), and measure/fix any CPU upload regression from `#964`'s
byte-by-byte `MaybeUninit::write` loop into uncached staging memory
(`input.rs:67-93`).

Non-goals: deduplicating `H264_LEVELS`/`H265_LEVELS` or `SpsBuilder` crop /
rational framerates (owned by
[h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md));
rewriting `src/mock.rs`.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` 24h audit):

- ✅ **Bound `bitstream_size` to addressable slice limits, eliminate silent
  non-AMD H.265 corruption risk, and benchmark `#964`'s staging copy in `m1`**
  ahead of any `0.1.0` publish of `kodecs-vkvideo`.

1. **Bound `bitstream_size` at session creation (`kodecs-vkvideo/src/session.rs:139`)**:
   - Although `Level::lowest` caps `pixels <= 35,651,584` and `alignment >= 1`
     prevents `u64` overflow in `(pixels * 3 + 65_536).next_multiple_of(alignment)`,
     an absurd driver-reported `min_bitstream_buffer_size_alignment` (e.g.
     `> isize::MAX as u64`, or `> u32::MAX` on 32-bit) produces a
     `bitstream_size` that cannot be mapped as a host slice (`Buffer::read`
     rejects `> isize::MAX`).
   - Validate `bitstream_size <= isize::MAX as u64` (and fits `usize`) at
     session creation, returning a typed `Error::Unsupported` immediately
     instead of deferring failure to allocation or readback.
   - Add a mock-driver regression test in `kodecs-vkvideo/src/mock/test.rs`
     reporting an unaddressable `min_bitstream_buffer_size_alignment` (e.g.
     `u64::MAX`) and verifying clean `Error::Unsupported` rejection under Miri.
2. **Eliminate silent H.265 corruption on unverified vendors (`kodecs-vkvideo/src/codec.rs:249-256, 560-583`)**:
   - `depth_inter: 3.min(deepest), depth_intra: 2.min(deepest)` was measured
     only on AMD RX 9070 / RADV. Either test and verify real NVIDIA/Intel
     Vulkan Video H.265 output bit-for-bit against FFmpeg / `kodecs-h265` and
     derive or validate the SPS transform depths (note `H265::verify` can check
     driver-emitted SPS overrides if available), OR fail loud with an explicit
     `Error::Unsupported` on unverified vendor/driver combinations until
     verified—never silently emit corrupt H.265 (`AGENTS.md` strict scope rule).
3. **Benchmark and optimize NV12 staging copy (`kodecs-vkvideo/src/input.rs:67-93`, `src/encoder.rs:395`)**:
   - Benchmark 1080p/4K NV12 staging copy before/after `#964`'s byte-by-byte
     `MaybeUninit::write` loop against a bulk slice write (`copy_from_slice`
     into `MaybeUninit` via `std::ptr::copy_nonoverlapping` inside `resources.rs`
     or `MaybeUninit::copy_from_slice` once stable/helper in `resources.rs`,
     keeping `input.rs` `#![forbid(unsafe_code)]`), and prefer `HOST_CACHED`
     staging memory where available if measurable.
   - Record before/after measurements in PR `## Validation`.
4. **Verification**:
   - Run `nix develop --command just ci`, `just miri kodecs-vkvideo`, and
     `just vkvideo` on a Vulkan Video GPU host (noting any unverified GPU
     vendors explicitly in PR `## Validation`).

## Hosts

- linux - run `just ci`, `just miri kodecs-vkvideo`, staging copy benchmark, and `just vkvideo` on a Vulkan Video GPU.

## Related

- [align-unpublished-hw-apis](/quest/m2/align-unpublished-hw-apis.md) - `m2` hardware crate API consistency
- [h26x-level-and-builder-dedup](/quest/m2/h26x-level-and-builder-dedup.md) - `m2` level-table and builder dedup in the same files
