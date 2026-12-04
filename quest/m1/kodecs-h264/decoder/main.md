# [L] Decode Main profile: CABAC, B slices, and weighted prediction

## Goal

kodecs-h264 decodes progressive Main profile streams: CABAC entropy decoding, B
slices with spatial and temporal direct modes, and weighted prediction.
Every progressive Main conformance stream matches bit for bit, and the
safety proofs still hold.

## Plan

- CABAC is the serial bottleneck of every High-profile decode and the
  encoder will share its tables. Recommended: a branchless decoding engine
  with range and offset kept in registers, and coefficient significance maps
  decoded in batches. Measure against ffmpeg's `h264` on the CABAC-heavy clips
  before moving on.
