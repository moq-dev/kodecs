# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing or publishing, and fixes that cannot wait.
m1 holds everything else, kodecs-h264's harness and decoder
included; its real-time encoder (m2) and offline compression (m3) follow the
decoder ([kodecs-h264](/quest/m1/kodecs-h264/README.md)). Kodecs owns reusable
crate extractions (such as [kodecs-mpegts](/quest/m1/kodecs-mpegts/README.md))
and publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
