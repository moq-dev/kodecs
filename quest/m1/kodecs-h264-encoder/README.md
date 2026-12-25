# Speed up the kodecs-h264 encoder

## Goal

Make `kodecs-h264` 1080p and 4K software encoding scale cleanly past 16 cores
and cut per-frame single-thread cost without dropping single-slice compression,
changing the public `Encoder` API, or adding frame threading.

## Plan

Aligned with [m1](/quest/m1/README.md)'s priority on the H.264 encoder over
further decoder tuning, building on [#456](https://github.com/moq-dev/kodecs/pull/456)
and [#483](https://github.com/moq-dev/kodecs/pull/483). Each child quest lands
independently and preserves byte-identical output across any thread count.
