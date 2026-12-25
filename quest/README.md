# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds the next work: bugs that reach users (including live SRT sender bugs),
a Nightly and CI pipeline people can trust, and PipeWire's pre-adoption FFI API.
m2 holds native Rattle graduation and ports for all six pure-Rust codec and
protocol crates (`rattle-port/` plus `kodecs-h265` and `kodecs-h264` CABAC/MC),
new native Rattle sans-IO container extractions from MoQ (`kodecs-mp4`,
`kodecs-flv`), pure-Rust big features gated behind their crate's Rattle port,
Linux FFI async hardware pipelines, dependency trimming, developer experience,
and recurring audits and upstream syncs. New pure-Rust crates are written in
native Rattle per `AGENTS.md`. Kodecs owns reusable crate changes and
publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
