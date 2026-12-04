# [L] High profile for live: CABAC and the 8x8 transform

## Goal

kodecs-h264 encodes progressive High profile without B-frames: CABAC entropy
coding, the 8x8 transform with 8x8 intra prediction, and adaptive choice
between 4x4 and 8x8 transforms. On the harness, BD-rate improves over its
Constrained Baseline output, and latency and speed are reported against x264
`zerolatency`, which uses the same tools.

## Plan

- Share CABAC's context tables and state transitions with the decoder; the
  encoder's engine is the trailing entropy stage of the
  [pipeline](/quest/m2/kodecs-h264/pipeline.md), so its speed bounds the
  wavefront's.
- Estimate CABAC bit costs from tables for mode decision; exact coding only
  in the entropy stage.

## Required

- [Pipeline](/quest/m2/kodecs-h264/pipeline.md) - the entropy stage CABAC replaces CAVLC in
- [High decoder](/quest/m1/kodecs-h264/decoder/high.md) - the 8x8 transform to check output against and share; the decoder's CABAC tables and engine (`decode/cabac.rs`, `decode/tables.rs`) already ship
