# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds the next work: bugs that reach users and a Nightly people can trust.
m2 holds async hardware pipelines, H.264/RTMP/H.265 follow-ups, sans-IO
container extractions from MoQ, dependency trimming, developer experience
(docs, benchmarks, and WASM demos), and recurring audits and upstream syncs.
Kodecs owns reusable crate changes and publishing; MoQ owns downstream adoption
in its [quest tree](https://github.com/moq-dev/moq/tree/main/quest).
