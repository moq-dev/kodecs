# kodecs questline

## Goal

Keep kodecs's crates proven, fast, misuse-proof, and current with their
upstream sources, each published on crates.io under its own version line.

## Plan

m0 holds urgent work: broken landing, CI, or publishing, and fixes that cannot wait.
m1 holds immediate correctness and verification gates: bugs that reach users,
mechanical `AGENTS.md` lints, merge-queue `semver` and `reference` gates,
WASM/`+simd128` and binary-size gates, `mir2rs` Miri and 32-bit verification,
x86-64 AVX2 and NVENC mock fuzzing, and trustworthy Nightly hardware CI.
m2 holds completing the native Rattle port of `kodecs-h264` and retiring Verus
(`rattle-port/`), adopting advanced Rattle and AnTT capabilities
(`rattle-advanced-features/`), pruning dual Rattle layouts, compat crutches,
fat Rust shells (`shrink-rust-shells/`), and browser `mp4box`, adding Nightly
mutation testing, owning the remaining platform hardware video backends
(`platform-hw-backends/`), building clean-room native-Rattle `kodecs-webrtc`
(`kodecs-webrtc/`), pushing the post-Rattle codec frontier
(`h264-beat-x264-live/`, `h265-software-decoder/`, `opus-perf-parity/`),
refreshing `BENCHMARKS.md`, and recurring upstream syncs.
All pure-Rust crates run on native Rattle cores per `AGENTS.md`. Kodecs owns
reusable crate changes and publishing; MoQ owns downstream adoption in its
[quest tree](https://github.com/moq-dev/moq/tree/main/quest).
