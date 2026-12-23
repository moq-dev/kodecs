# The encoder keeps up with live video

## Goal

kodecs-h264's Constrained Baseline encoder keeps up with 1080p30 on a desktop CPU:
faster kernels, which have landed, then macroblock rows split across threads when the
caller asks. It is moq-video's default software encoder, and one fast core could not
sustain even 720p30 at 3 Mbps
([moq-dev/moq#12824](https://github.com/moq-dev/moq/issues/12824)).

## Plan

Milliseconds a camera picture on one core of an Azure Xeon 6973P-C that also ran CI,
the median of five trials on 2026-12-22 (`just compression speed`). A 30 fps picture
has 33 ms:

| Stream | P before | P now | IDR before | IDR now |
| --- | ---: | ---: | ---: | ---: |
| 720p, 3 Mbps | 96 | 19 | 94 | 33 |
| 1080p, 3 Mbps | 161 | 32 | 157 | 44 |
| 1080p, 6 Mbps | 192 | 38 | 174 | 65 |

A 1080p P picture takes 299M instructions where it took 1862M. No one kernel dominates
what is left: about 14% interpolates the sub-sample search's candidates, 10% estimates
the picture's complexity for rate control, 8% deblocks, and 7% each scores SATD,
quantizes, and writes CAVLC.

Out of scope: B pictures, CABAC, High profile, and lookahead. The
[clean-room rule](/quest/m1/kodecs-h264/README.md) covers all encoder work.
