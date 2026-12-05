# Offline compression

## Goal

For recordings and video on demand, where latency doesn't matter, kodecs-h264's
encoder trades latency for compression: B-frames, lookahead, macroblock-tree
rate control, and rate-distortion optimized decisions. On the
[encoder harness](/kodecs-h264-reference/README.md), its BD-rate is reported
against x264's `veryfast` and `medium` presets (without `zerolatency`) at
matched speed. The real-time path is unchanged: every child's tool is off in
the real-time configuration, and its latency doesn't regress.

## Plan

- Priority second to real time (maintainer, 2026-11-28). Re-plan the children
  with `/quest-plan` when [the real-time encoder](/quest/m2/kodecs-h264/README.md) lands, since its pipeline
  and rate control decide how much of this they can share.

## Required

- [The real-time encoder](/quest/m2/kodecs-h264/README.md) - the encoder this extends
