# [L] Encode Constrained Baseline I frames

## Goal

kodecs-h264 writes valid Constrained Baseline streams of I frames: NAL units,
SPS, PPS, slice headers, CAVLC, 16x16 and 4x4 intra prediction chosen by SATD,
forward transform and quantization, and reconstruction. Every stream passes the
[encoder harness's](/quest/m2/kodecs-h264/harness.md) decode check, and its
compression is reported against x264 and OpenH264 on intra-only settings.

## Plan

- Reuse the decoder's intra prediction, inverse transforms, and bitstream
  reader types, and kodecs-h264's clean NAL, parameter-set, and
  slice-header writer (`SpsBuilder`, `SliceHeader::write`); the macroblock-layer writer
  mirrors the reader the same way, so each syntax element exists once.
- Scalar kernels first, through the same dispatch table and scalar-twin tests
  as the decoder; [encoder speed](/quest/m2/kodecs-h264/speed.md) adds SIMD.

## Required

- [Encoder harness](/quest/m2/kodecs-h264/harness.md) - the decode check and benchmarks this must pass
- [Baseline decoder](/quest/m1/kodecs-h264/decoder/baseline.md) - the intra prediction, transforms, and decoder the encoder's output is checked against
