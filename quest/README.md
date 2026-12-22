# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds the next work: bugs that reach users, a Nightly people can trust, the H.264
[encoder](/quest/m1/kodecs-h264/encoder/README.md), publishing
[kodecs-mpegts](/quest/m1/kodecs-mpegts/README.md), and new APIs for
[SRT](/quest/m1/kodecs-srt/README.md) and
[PipeWire](/quest/m1/kodecs-pipewire/README.md) that are hard to misuse.
m2 holds H.264 decoder speed, the same API work for the other forked crates, unsafe
code moving here from MoQ, post-0.1.0 follow-ups, and recurring audits.
Kodecs owns reusable crate changes and publishing; MoQ owns downstream adoption
in its [quest tree](https://github.com/moq-dev/moq/tree/main/quest).
