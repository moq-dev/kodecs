# [L] Encode Constrained Baseline I frames

## Goal

kodecs-h264 writes valid Constrained Baseline streams of I frames: NAL units,
SPS, PPS, slice headers, CAVLC, 16x16 and 4x4 intra prediction chosen by SATD,
forward transform and quantization, and reconstruction. Every stream passes the
[encoder harness's](/kodecs-h264-reference/README.md) decode check, and its
compression is reported against x264 and OpenH264 on intra-only settings.

## Plan

- Reuse the decoder's intra prediction, inverse transforms, and bitstream
  reader types, and kodecs-h264's clean NAL, parameter-set, and
  slice-header writer (`SpsBuilder`, `SliceHeader::write`); the macroblock-layer writer
  mirrors the reader the same way, so each syntax element exists once.
- Put kodecs-h264 behind kodecs-h264-harness's `Encoder` trait and into
  `kodecs_h264_reference::lineup` and `tests/encode.rs`, so `just reference` checks its
  streams and `just compression` and the encode bench report it. Gating it on its own last run,
  and returning the encode bench to Nightly, is
  [gate](/quest/m2/kodecs-h264/gate.md)
  ([#150](https://github.com/moq-dev/kodecs/issues/150)).
- Scalar kernels first, through the same dispatch table and scalar-twin tests
  as the decoder; [encoder speed](/quest/m2/kodecs-h264/speed.md) adds SIMD.
