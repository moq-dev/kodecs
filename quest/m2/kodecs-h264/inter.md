# [L] Encode P frames with fast motion search

## Goal

kodecs-h264 encodes P frames: motion search with quarter-pixel refinement, P-skip
decided early, and one or two reference frames. At x264 `veryfast` +
`zerolatency` speed on one core, its BD-rate on camera clips is reported
against x264 and OpenH264, and every stream passes the decode check.

## Plan

- Recommended search: start from the neighbors' and the co-located previous
  frame's motion vectors, refine with a small diamond, stop early when the best
  cost stops improving, and check skip before anything else. Live content
  mostly holds still or pans, so predictors carry most blocks.
- Mode decision by SATD, not full rate-distortion optimization, at this stage;
  [offline compression](/quest/m3/kodecs-h264/README.md) adds RDO.
