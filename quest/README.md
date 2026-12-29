# kodecs questline

## Goal

Keep kodecs's crates correct, fast, and current with their upstream sources,
each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds the next work: bugs that reach users (including live SRT sender bugs),
a Nightly and CI pipeline people can trust, and PipeWire's pre-adoption FFI API.
m2 holds completing the native Rattle port of `kodecs-h264` and retiring Verus
(`rattle-port/`), adopting advanced Rattle and AnTT capabilities across our
native-Rattle crates (`rattle-advanced-features/`), expanding permanent native
and `wasm32 +simd128` footprint/benchmark coverage, owning the remaining
platform and cross-vendor hardware video backends (`platform-hw-backends/` —
`kodecs-videotoolbox`, `kodecs-mediafoundation`, `kodecs-vkvideo`,
`kodecs-mediacodec`), building clean-room native-Rattle `kodecs-webrtc`
(`kodecs-webrtc/`), and recurring upstream syncs.
New pure-Rust crates are written in native Rattle per `AGENTS.md`. Kodecs owns
reusable crate changes and publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
