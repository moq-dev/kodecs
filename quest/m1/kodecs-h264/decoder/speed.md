# [L] Beat ffmpeg's decoder on single-core speed

## Goal

Profile kodecs-h264 against ffmpeg's `h264` and OpenH264 on the harness's benchmark
clips, and close the gap to ffmpeg, then pass it: SIMD and assembly kernels
for the hot paths, less control-code overhead, and memory layout. Each change
keeps output bit-exact and every proof passing, and reports its effect.

## Plan

- No fixed bar (maintainer, 2026-11-28): ffmpeg is the number to beat, and
  OpenH264 is the comparison for what kodecs-h264 replaces.
- Where the incumbents leave room, to check against profiles before relying on
  it: OpenH264's decoder kernels are mostly SSE2 and SSSE3 with little AVX2 and
  no AVX-512, and its NEON is basic; ffmpeg's H.264 kernels are mostly SSE2-era
  too. Recommended order: AVX2 and NEON for motion compensation, inverse
  transforms, and deblocking first (deblocking several edges per instruction
  at 256 bits), then AVX-512 where a host has it, then SVE2.
- Beyond kernels: the CABAC engine (see [Main](/quest/m1/kodecs-h264/decoder/main.md)),
  fewer branches in macroblock-type dispatch, and prefetching reference blocks
  a macroblock ahead.
- Find an AVX-512 host with `every-host` before that step; the planning host
  has none.
- Recommended: no frame threading (see the [epic](/quest/m1/kodecs-h264/decoder/README.md)).
  Slice threading only if real live streams carry multiple slices, which
  low-latency encoders often do.

## Hosts

- linux - x86_64 kernels (AVX2, AVX-512)
- macos - arm64 kernels (NEON)

## Required

- [High](/quest/m1/kodecs-h264/decoder/high.md) - the full decoder this measures
- [Kernels](/quest/m1/kodecs-h264/decoder/kernels.md) - the scalar twins new kernels are checked against
- [Clips](/quest/m1/kodecs-h264/clips.md) - the real-world clips it profiles on
