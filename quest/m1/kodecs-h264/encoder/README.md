# The encoder keeps up with live video

## Goal

kodecs-h264's Constrained Baseline encoder keeps up with 1080p30 on a desktop CPU:
faster kernels first, then macroblock rows split across threads when the caller
asks. It is moq-video's default software encoder, and today one fast core cannot
sustain even 720p30 at 3 Mbps
([moq-dev/moq#12824](https://github.com/moq-dev/moq/issues/12824)).

## Plan

Measured 2026-12-21 on one Ryzen 9950X core shared with other work, so read the
numbers as within about 10%:

| Stream | Now | With the prototyped steps |
| --- | ---: | ---: |
| 720p, 3 Mbps | 44 ms | 24.5 ms |
| 1080p, 3 Mbps | 81 ms | 51 ms |
| 1080p, 6 Mbps | 102 ms | 57 ms |

These are camera clips, per picture. A 30 fps picture has 33 ms. IDR pictures at
1080p still take 80 to 105 ms with the prototyped steps. OpenH264 encoded 1080p at
114 fps against 11 for this encoder in
[moq-dev/kodecs#252](https://github.com/moq-dev/kodecs/pull/252).

Out of scope: B pictures, CABAC, High profile, and lookahead. The
[clean-room rule](/quest/m1/kodecs-h264/README.md) covers all encoder work.
