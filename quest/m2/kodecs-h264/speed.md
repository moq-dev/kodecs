# [L] Encoder kernels in SIMD and assembly

## Goal

The encoder's hot kernels run in SIMD and assembly with scalar twins: SAD
and SATD (four candidates at a time), forward transforms, quantization,
sub-pixel interpolation and intra prediction (shared with the decoder), and
CABAC cost estimation. Kani's proofs extend to the scalar forward transforms
and quantization. On the harness, kodecs-h264 matches or beats x264 `ultrafast` and
`veryfast` speed under `zerolatency` at better BD-rate.

## Plan

- x264's kernels are mature and hand-tuned, so expect the wins from
  architecture (the pipeline, skipped work on screen content) more than from
  out-coding its assembly; profile before writing each kernel.
- The intra encoder's scalar SATD, forward transforms, and quantizers are
  plain functions; route each through the dispatch table with its SIMD twin and
  scalar-twin test.
- AVX2 and NEON first, then AVX-512 (on a host found with `every-host`),
  then SVE2, as in the [decoder's speed quest](/quest/m1/kodecs-h264/decoder/speed.md).

## Hosts

- linux - x86_64 kernels (AVX2, AVX-512)
- macos - arm64 kernels (NEON)

## Required

- [Inter](/quest/m2/kodecs-h264/inter.md) - the motion search and mode decision these kernels serve
- [Decoder speed](/quest/m1/kodecs-h264/decoder/speed.md) - the shared kernels and dispatch this extends
