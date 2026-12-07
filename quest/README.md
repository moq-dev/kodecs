# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing or publishing, and fixes that cannot wait.
m1 holds the next work, including [kodecs-h264's decoder](/quest/m1/kodecs-h264/decoder/README.md).
The [real-time encoder](/quest/m2/kodecs-h264/README.md) is in m2 and
[offline compression](/quest/m3/kodecs-h264/README.md) is in m3.
Kodecs owns reusable crate changes and publishing. MoQ owns downstream adoption
in its [quest tree](https://github.com/moq-dev/moq/tree/main/quest).
