# [M] Add Vulkan Video H.264 and H.265 hardware decoding to kodecs-vkvideo

## Goal

Add runtime-loaded, zero-header Vulkan Video H.264 and H.265 hardware decoding
(`VK_KHR_video_decode_queue`, `VK_KHR_video_decode_h264`,
`VK_KHR_video_decode_h265`) to `kodecs-vkvideo` built directly over the shared
proven stateless bitstream parsers and generic `Dpb<H>` cores in `kodecs-h264`
and `kodecs-h265` (matching `kodecs-vaapi` and `VISION.md` North-Star Bet #3),
with offline mock-driver, Miri, and fuzz coverage plus `just vkvideo` GPU
round-trip tests verified against `kodecs-h264`, `kodecs-h265`, and FFmpeg.

Non-goals: AV1 Vulkan Video decoding (`VK_KHR_video_decode_av1`, separate
follow-up once `kodecs` has a proven AV1 parser/DPB); software fallback when a
GPU lacks decode extensions (must fail loud with `Error::Unsupported`); or
C headers / Vulkan SDK build dependencies.

## Plan

Decided 2027-01-01 (maintainer, `/quest-plan` vision backlog audit):

- ✅ Plan Vulkan Video H.264/H.265 decode in `m3` so `kodecs-vkvideo` delivers
  a complete cross-vendor hardware encode + decode backend over the shared
  proven Rattle `Dpb<H>` cores, rather than remaining encode-only
  (`kodecs-vkvideo/README.md:18`).

1. **Extend `Device` to open decode queues and extensions on demand**:
   - Generalize `kodecs-vkvideo/src/device.rs` (`Device::open` / capability
     requests) so callers can request encode and/or decode operations per codec
     (`VK_KHR_video_decode_queue`, `VK_KHR_video_decode_h264`,
     `VK_KHR_video_decode_h265`, `QueueFlags::VIDEO_DECODE_KHR`) cleanly
     without breaking existing encode-only callers (or with a clean `0.x` API
     before `1.0`).
   - Fail loudly with `Error::Unsupported` naming why each candidate GPU was
     refused when decode extensions or required capabilities are absent.
2. **Implement `Decoder` over proven `kodecs_h264::dpb::Dpb` and
   `kodecs_h265::dpb::Dpb`**:
   - Parse Annex B access units with `kodecs_h264::Parser` /
     `kodecs_h265::Parser` and drive DPB slot allocation, reference lists, and
     output-order bumping through `kodecs_h264::dpb::Dpb<Slot>` and
     `kodecs_h265::dpb::Dpb<Slot>` (zero duplicated DPB state machines).
   - Manage Vulkan video session parameters (SPS/PPS/VPS objects), DPB image
     slots (`VIDEO_DECODE_DPB_KHR`, handling both distinct-output and
     coincident-DPB driver capability modes), bitstream staging buffers with
     explicit `isize::MAX` addressability guards, and fence/semaphore
     synchronization so every error path and `Drop` fences in-flight GPU work
     before freeing or reusing surfaces (`AGENTS.md` hardware/FFI rule).
   - Support NV12 CPU download (cropped to visible conformance window), expose
     the converged async `submit` / `receive` / `flush` decode API convention
     recorded in
     [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md)
     (preserving caller `u64` timestamps cleanly through reorder and `flush()`,
     using `FrameRate`, `NonZeroU32` dimensions, and `Range::{Limited, Full}`
     with a compile-time API shape test).
3. **Offline mock, Miri, fuzz, and live GPU verification**:
   - Extend `kodecs-vkvideo/src/mock.rs` and `fuzz/` to exercise H.264 and
     H.265 decode command recording, DPB slot lifecycles, driver error
     injection, and `Drop` fencing under `just miri kodecs-vkvideo`.
   - Add `just vkvideo` hardware decode tests verifying bit-exact / cropped
     NV12 output on H.264 and H.265 test streams (including reordered B-frames
     and IDR cuts) against `kodecs-h264` and `kodecs-h265` software decoders
     with Vulkan validation layers enabled.
   - Update `kodecs-vkvideo/README.md`, `README.md`, and `llms.txt`, and run
     `nix develop --command just ci` and `just miri kodecs-vkvideo`.

## Hosts

- linux - run `just ci`, `just miri kodecs-vkvideo`, and `just vkvideo` on a Vulkan Video-capable GPU with validation layers.

## Related

- [mediafoundation-api-convergence-and-session0](/quest/m2/mediafoundation-api-convergence-and-session0.md) - shared hardware video API convention across all 6 video crates
