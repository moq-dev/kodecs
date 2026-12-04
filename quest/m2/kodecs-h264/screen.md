# [L] Screen content: damage rectangles, block-hash motion, and sharp text

## Goal

kodecs-h264 encodes screen captures with less work and fewer bits than x264 and
OpenH264. The caller can pass the regions that changed since the last frame,
and kodecs-h264 codes every other block outside the intra-refresh column
without motion search. Block hashes find
scrolled and moved regions that motion search's small window misses. Mode
decision and adaptive quantization keep text and edges sharp. On the harness's
screen clips, speed and BD-rate beat x264 `zerolatency`'s, and a slide change
stays within the frame budget without a long quality dip.

## Plan

- Damage rectangles are trusted: a wrong hint makes a wrong picture, so
  document it as the caller's contract and test that a full-frame hint matches
  no hint. Damage is relative to the last encoded frame, so accumulate it across
  frames rate control drops until an encoded frame covers it.
- Intra refresh wins over damage: a macroblock [rate](/quest/m2/kodecs-h264/rate.md)'s
  refresh column selects is intra coded even when undamaged, so a decoder
  joining mid-stream still becomes clean on a static screen. Every other
  undamaged macroblock takes the path below.
- An undamaged macroblock skips motion search, but P-skip infers its motion
  vector from neighbors, which may be moving (beside scrolled content). Emit
  P-skip only when the inferred prediction is the zero-motion one; otherwise
  code an explicit zero-motion inter block with no residual.
- Hash 8x8 blocks of each reference frame once; look up exact matches for
  each macroblock before regular search. Scrolling is the common case.
- Text: prefer 4x4 intra and transforms on high-contrast blocks, and spend
  bits on edges rather than flat regions.
- The harness's raw sources cover scrolling text and an editor (`source-screen`) and slide
  changes (`source-slides`). Add a game capture the same way, with
  `kodecs-h264-harness/clips/sources.sh` and `upload.sh` and a bitrate ladder in
  `kodecs_h264_reference::lineup::ladder`, from a game whose art licence allows redistribution.
- Detect a scene cut (a slide change) from the damage area or a cheap
  difference, and let [rate control](/quest/m2/kodecs-h264/rate.md) spread the
  cost across the next frames instead of one oversized frame.

## Required

- [Rate](/quest/m2/kodecs-h264/rate.md) - the frame budget a slide change must stay within
