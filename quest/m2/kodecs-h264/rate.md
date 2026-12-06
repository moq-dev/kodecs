# [L] Real-time rate control with intra refresh

## Goal

kodecs-h264 holds a target bitrate with a one-frame VBV: per-row QP control keeps
each frame within its byte budget, a slice can be capped in bytes, the target
can change at any frame without a reset, and a frame can be skipped when the
budget runs out. The skip is decided from VBV fullness before the frame's
first byte goes out; once rows stream, an overrun is absorbed by per-row QP.
Bytes already sent can't shrink, so before releasing each row, reserve what
the remaining rows need at the highest QP (plus the slice syntax), and skip
the frame up front when even that does not fit. Intra refresh replaces periodic IDR frames: a column of
intra macroblocks sweeps the picture, with recovery-point SEI so a decoder
joining mid-stream knows when it is clean, and an IDR only on request. The
harness shows frame-size variance and latency below x264's VBV and intra
refresh at equal BD-rate.

## Plan

- Per-row QP decisions run inside the [pipeline's](/quest/m2/kodecs-h264/pipeline.md)
  wavefront, so the size prediction for later rows uses the rows already
  coded in this frame and the same rows in the last one.
- Motion vectors in refreshed regions must not reference the not-yet-refreshed
  area, or the refresh never completes; constrain search there.
- Count the target bitrate against the level's `MaxBR` when picking the SPS
  level; the fixed-QP intra encoder picks it from frame size, macroblock rate,
  and NAL unit size alone.
- A moq group starts at a keyframe for subscribers joining it. Recommended:
  an IDR on group boundaries the application requests, intra refresh between
  them; the API exposes both.

## Required

- [Pipeline](/quest/m2/kodecs-h264/pipeline.md) - the wavefront the per-row QP control runs in
